import AIInsightHumanVerdict from "../../Types/AI/AIInsightHumanVerdict";
import AIInsightType from "../../Types/AI/AIInsightType";
import AIRunAutoGrade from "../../Types/AI/AIRunAutoGrade";
import FixProductionStatus from "../../Types/AI/FixProductionStatus";
import AutoRemediationExecutionMode from "../../Types/AutoRemediation/AutoRemediationExecutionMode";
import AutoRemediationSuggestionStatus from "../../Types/AutoRemediation/AutoRemediationSuggestionStatus";
import AutoRemediationVerificationStatus from "../../Types/AutoRemediation/AutoRemediationVerificationStatus";

/*
 * Adaptive Autonomy Policy (Issue #13196).
 *
 * Pure, deterministic state machine and threshold math closing the
 * Eval-to-Policy loop:
 *
 *   1. Rule auto-demotion: any autonomous rule (FullAuto / BypassApproval /
 *      Automatic / WithoutAsking) whose rolling verified-fixed rate drops
 *      below the safety floor over at least `minRuns` settled runs is
 *      demoted back to approval-gated execution (Suggest / AskForApproval),
 *      with hysteresis cooldown and post-change run isolation so rules
 *      never flap.
 *   2. Rule promotion-readiness: approval-gated rules (Suggest /
 *      AskForApproval / RequireApproval) with sustained high human approval
 *      and verified-fixed rates over a trustworthy sample corpus and zero
 *      recent regression streak receive a structured promotion recommendation
 *      (never silent auto-promotion).
 *   3. Detector noise tuning: per-(projectId, insightType) human dismiss
 *      rates from AIInsight.humanVerdict adaptively tighten detector
 *      sensitivity thresholds (bounded multiplier in [1.0, 3.0]), suppress
 *      chronically dismissed detectors or repeating fingerprints, and apply
 *      time-based recovery decay so detectors heal once noise subsides.
 *   4. Investigation health summary: rolling AIRun.autoGrade precision
 *      respecting the trustworthy corpus size floor.
 *
 * HONESTY RULE (matching EvalScores): every rate is null when its
 * denominator is 0. Small samples never fabricate 0% or 100%, and never
 * trigger policy mutations below their minimum sample floor.
 *
 * Pure and IO-free: safe to import from Common/Server, Workers, and UI.
 */

const HOUR_IN_MS: number = 60 * 60 * 1000;
const DAY_IN_MS: number = 24 * HOUR_IN_MS;

/*
 * Aligned with EvalScores.MINIMUM_TRUSTWORTHY_CORPUS_SIZE (20).
 * Below this many labeled observations, statistical precision/dismiss rates
 * are noise rather than trustworthy measurement.
 */
export const ADAPTIVE_AUTONOMY_MIN_CORPUS_SIZE: number = 20;

// Demotion defaults (safety-first floor with hysteresis).
export const DEFAULT_DEMOTION_MIN_RUNS: number = 5;
export const DEFAULT_DEMOTION_MIN_VERIFIED_RATE: number = 0.6;
export const DEFAULT_DEMOTION_COOLDOWN_HOURS: number = 24;
export const DEFAULT_LOOKBACK_WINDOW_DAYS: number = 30;

// Promotion-readiness defaults (high bar + zero recent regressions).
export const DEFAULT_PROMOTION_MIN_CORPUS_SIZE: number =
  ADAPTIVE_AUTONOMY_MIN_CORPUS_SIZE;
export const DEFAULT_PROMOTION_MIN_SETTLED_RUNS: number = 10;
export const DEFAULT_PROMOTION_MIN_APPROVAL_RATE: number = 0.9;
export const DEFAULT_PROMOTION_MIN_VERIFIED_RATE: number = 0.85;
export const DEFAULT_PROMOTION_RECENT_ZERO_FAILURE_STREAK: number = 5;
export const DEFAULT_PROMOTION_POST_DEMOTION_COOLDOWN_HOURS: number = 72;

// Detector noise tuning defaults (bounded multiplier + recovery decay).
export const DEFAULT_DETECTOR_MIN_VERDICT_CORPUS_SIZE: number =
  ADAPTIVE_AUTONOMY_MIN_CORPUS_SIZE;
export const DEFAULT_DETECTOR_TIGHTEN_DISMISS_RATE: number = 0.5;
export const DEFAULT_DETECTOR_SUPPRESS_DISMISS_RATE: number = 0.85;
export const DEFAULT_DETECTOR_RECOVERY_DISMISS_RATE: number = 0.25;
export const DEFAULT_DETECTOR_MIN_SENSITIVITY_MULTIPLIER: number = 1.0;
export const DEFAULT_DETECTOR_MAX_SENSITIVITY_MULTIPLIER: number = 3.0;
export const DEFAULT_DETECTOR_TIGHTEN_STEP: number = 0.25;
export const DEFAULT_DETECTOR_RECOVERY_DECAY_PER_DAY: number = 0.05;
export const DEFAULT_DETECTOR_SUPPRESSION_AUTO_RELEASE_DAYS: number = 14;
export const DEFAULT_DETECTOR_PATTERN_MIN_DISMISSALS: number = 5;
export const DEFAULT_DETECTOR_MAX_SUPPRESSED_FINGERPRINTS: number = 50;

// Investigation auto-grade health floor.
export const DEFAULT_INVESTIGATION_MIN_PRECISION: number = 0.6;

export enum AdaptiveAutonomyMode {
  FullAuto = "FullAuto",
  BypassApproval = "BypassApproval",
  Automatic = "Automatic",
  WithoutAsking = "WithoutAsking",
  Suggest = "Suggest",
  AskForApproval = "AskForApproval",
  RequireApproval = "RequireApproval",
}

export type AdaptiveAutonomyModeInput =
  | AutoRemediationExecutionMode
  | AdaptiveAutonomyMode
  | string;

export enum AdaptiveRuleDemotionReason {
  DemoteBelowSafetyFloor = "demote_below_safety_floor",
  AlreadyApprovalGated = "already_approval_gated",
  CooldownActive = "cooldown_active",
  InsufficientSample = "insufficient_sample",
  HealthyVerifiedRate = "healthy_verified_rate",
}

export enum AdaptiveRulePromotionReason {
  ReadyForPromotion = "ready_for_promotion",
  AlreadyAutonomous = "already_autonomous",
  PostDemotionCooldown = "post_demotion_cooldown",
  InsufficientSample = "insufficient_sample",
  RecentRegressionStreak = "recent_regression_streak",
  ApprovalRateBelowThreshold = "approval_rate_below_threshold",
  VerifiedRateBelowThreshold = "verified_rate_below_threshold",
}

export enum DetectorNoiseTuningAction {
  InsufficientData = "insufficient_data",
  Baseline = "baseline",
  Tighten = "tighten",
  HoldHysteresis = "hold_hysteresis",
  Recover = "recover",
  Suppress = "suppress",
  HoldSuppressed = "hold_suppressed",
  ReleaseSuppression = "release_suppression",
}

export interface RuleRunOutcome {
  suggestionId?: string | undefined;
  executedAt: Date;
  status: AutoRemediationSuggestionStatus;
  verificationStatus?: AutoRemediationVerificationStatus | null | undefined;
  fixProductionStatus?: FixProductionStatus | null | undefined;
  autoGrade?: AIRunAutoGrade | null | undefined;
  incidentId?: string | undefined;
  alertId?: string | undefined;
}

export interface AdaptiveRuleHysteresisState {
  lastDemotedAt?: Date | string | null | undefined;
  lastPromotedAt?: Date | string | null | undefined;
  lastModeChangedAt?: Date | string | null | undefined;
  demotionCount?: number | undefined;
  lastEvaluatedAt?: Date | string | null | undefined;
  lastAuditNote?: string | null | undefined;
}

export interface AdaptiveDemotionConfig {
  minRuns: number;
  minVerifiedRate: number;
  hysteresisCooldownHours: number;
  lookbackWindowDays: number;
  onlyCountPostChangeRuns: boolean;
}

export interface AdaptivePromotionConfig {
  minCorpusSize: number;
  minSettledRuns: number;
  minApprovalRate: number;
  minVerifiedRate: number;
  recentZeroFailureStreak: number;
  postDemotionCooldownHours: number;
  lookbackWindowDays: number;
}

export interface DetectorNoiseTuningConfig {
  minVerdictCorpusSize: number;
  lookbackWindowDays: number;
  tightenDismissRateThreshold: number;
  suppressDismissRateThreshold: number;
  recoveryDismissRateThreshold: number;
  minSensitivityMultiplier: number;
  maxSensitivityMultiplier: number;
  tightenStep: number;
  recoveryDecayPerDay: number;
  suppressionAutoReleaseDays: number;
  patternMinDismissals: number;
  maxSuppressedFingerprints: number;
}

export interface AdaptiveInvestigationHealthConfig {
  minCorpusSize: number;
  minPrecisionRate: number;
  lookbackWindowDays: number;
}

export interface AdaptiveAutonomyConfig {
  demotion: AdaptiveDemotionConfig;
  promotion: AdaptivePromotionConfig;
  detector: DetectorNoiseTuningConfig;
  investigation: AdaptiveInvestigationHealthConfig;
}

export interface RuleDemotionEvaluation {
  ruleId: string;
  ruleName: string;
  projectId: string;
  currentMode: AdaptiveAutonomyMode;
  targetMode: AdaptiveAutonomyMode;
  targetExecutionMode: AutoRemediationExecutionMode;
  shouldDemote: boolean;
  reason: AdaptiveRuleDemotionReason;
  sampleTooSmall: boolean;
  inCooldown: boolean;
  cooldownEndsAt: Date | null;
  verifiedCount: number;
  failedCount: number;
  pendingCount: number;
  skippedCount: number;
  settledRuns: number;
  verifiedFixedRate: number | null;
  consecutiveRecentFailures: number;
  safetyFloorRate: number;
  minRunsRequired: number;
  lookbackWindowDays: number;
  effectiveWindowStart: Date;
}

export interface RulePromotionEvaluation {
  ruleId: string;
  ruleName: string;
  projectId: string;
  currentMode: AdaptiveAutonomyMode;
  recommendedMode: AdaptiveAutonomyMode;
  isReadyForPromotion: boolean;
  reason: AdaptiveRulePromotionReason;
  sampleTooSmall: boolean;
  inPostDemotionCooldown: boolean;
  cooldownEndsAt: Date | null;
  approvedCount: number;
  dismissedCount: number;
  decidedCount: number;
  approvalRate: number | null;
  verifiedCount: number;
  failedCount: number;
  settledRuns: number;
  verifiedFixedRate: number | null;
  recentVerifiedStreak: number;
  recentFailuresInStreakWindow: number;
  confidenceScore: number;
  lookbackWindowDays: number;
}

export interface DetectorVerdictRecord {
  insightId?: string | undefined;
  verdict: AIInsightHumanVerdict;
  verdictAt: Date;
  fingerprint?: string | null | undefined;
}

export interface DetectorNoiseTuningState {
  sensitivityMultiplier: number;
  suppressed: boolean;
  suppressedFingerprints: Array<string>;
  dismissRate?: number | null | undefined;
  verdictCount?: number | undefined;
  lastEvaluatedAt?: Date | string | null | undefined;
  lastVerdictAt?: Date | string | null | undefined;
  lastTightenedAt?: Date | string | null | undefined;
  action?: DetectorNoiseTuningAction | undefined;
}

export interface DetectorNoiseTuningEvaluation {
  projectId: string;
  insightType: AIInsightType;
  action: DetectorNoiseTuningAction;
  sampleTooSmall: boolean;
  confirmedCount: number;
  dismissedCount: number;
  totalVerdicts: number;
  dismissRate: number | null;
  previousSensitivityMultiplier: number;
  sensitivityMultiplier: number;
  wasSuppressed: boolean;
  suppressed: boolean;
  suppressedFingerprints: Array<string>;
  changed: boolean;
  lookbackWindowDays: number;
  evaluatedAt: Date;
  lastVerdictAt: Date | null;
  lastTightenedAt: Date | null;
}

export interface InvestigationGradeRecord {
  runId?: string | undefined;
  autoGrade: AIRunAutoGrade;
  gradedAt: Date;
}

export interface InvestigationHealthEvaluation {
  projectId: string;
  matchCount: number;
  partialCount: number;
  mismatchCount: number;
  gradedCount: number;
  precisionRate: number | null;
  sampleTooSmall: boolean;
  belowSafetyFloor: boolean;
  safetyFloorRate: number;
  minCorpusSize: number;
  lookbackWindowDays: number;
}

export interface AdaptiveAutonomyOwnerNotification {
  type: "rule_auto_demoted";
  severity: "warning";
  projectId: string;
  projectName?: string | undefined;
  ruleId: string;
  ruleName: string;
  previousMode: AdaptiveAutonomyMode;
  newMode: AdaptiveAutonomyMode;
  newExecutionMode: AutoRemediationExecutionMode;
  subject: string;
  summaryText: string;
  auditMarkdown: string;
  dashboardPath: string;
  metrics: {
    verifiedCount: number;
    failedCount: number;
    settledRuns: number;
    verifiedFixedRate: number | null;
    safetyFloorRate: number;
    lookbackWindowDays: number;
    consecutiveRecentFailures: number;
  };
}

export interface AdaptiveAutonomyPromotionRecommendation {
  ruleId: string;
  ruleName: string;
  projectId: string;
  currentMode: AdaptiveAutonomyMode;
  recommendedMode: AdaptiveAutonomyMode;
  approvalRate: number;
  verifiedFixedRate: number;
  decidedCount: number;
  settledRuns: number;
  recentVerifiedStreak: number;
  confidenceScore: number;
  summaryText: string;
  auditMarkdown: string;
  evaluatedAt: string;
}

function toTimestamp(value: Date | string | null | undefined): number | null {
  if (value === null || value === undefined) {
    return null;
  }

  const time: number =
    value instanceof Date ? value.getTime() : Date.parse(value);

  return Number.isFinite(time) ? time : null;
}

function roundToTwoDecimals(value: number): number {
  return Math.round(value * 100) / 100;
}

function clampRate(value: number, fallback: number): number {
  if (!Number.isFinite(value)) {
    return fallback;
  }

  return Math.min(1, Math.max(0, value));
}

function clampPositiveInt(value: number, fallback: number): number {
  if (!Number.isFinite(value) || value < 1) {
    return fallback;
  }

  return Math.floor(value);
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

function sanitizeLabel(value: string, fallback: string): string {
  const trimmed: string = (value || "").replace(/\s+/g, " ").trim();

  if (!trimmed) {
    return fallback;
  }

  return trimmed.length > 120
    ? `${trimmed.slice(0, 117).trimEnd()}...`
    : trimmed;
}

type SettledOutcomeKind = "verified" | "failed" | "pending" | "skipped" | null;

function classifyRunVerification(outcome: RuleRunOutcome): SettledOutcomeKind {
  if (outcome.verificationStatus) {
    switch (outcome.verificationStatus) {
      case AutoRemediationVerificationStatus.Verified:
        return "verified";
      case AutoRemediationVerificationStatus.Failed:
        return "failed";
      case AutoRemediationVerificationStatus.Pending:
        return "pending";
      case AutoRemediationVerificationStatus.Skipped:
        return "skipped";
    }
  }

  if (outcome.fixProductionStatus) {
    switch (outcome.fixProductionStatus) {
      case FixProductionStatus.Verified:
        return "verified";
      case FixProductionStatus.Regressed:
        return "failed";
      case FixProductionStatus.Watching:
      case FixProductionStatus.AwaitingDeploy:
        return "pending";
      case FixProductionStatus.Unverifiable:
        return "skipped";
    }
  }

  return null;
}

function isExecutedStatus(status: AutoRemediationSuggestionStatus): boolean {
  return (
    status === AutoRemediationSuggestionStatus.AutoExecuted ||
    status === AutoRemediationSuggestionStatus.Approved
  );
}

export default class AdaptiveAutonomyPolicy {
  public static getDefaultDemotionConfig(): AdaptiveDemotionConfig {
    return {
      minRuns: DEFAULT_DEMOTION_MIN_RUNS,
      minVerifiedRate: DEFAULT_DEMOTION_MIN_VERIFIED_RATE,
      hysteresisCooldownHours: DEFAULT_DEMOTION_COOLDOWN_HOURS,
      lookbackWindowDays: DEFAULT_LOOKBACK_WINDOW_DAYS,
      onlyCountPostChangeRuns: true,
    };
  }

  public static getDefaultPromotionConfig(): AdaptivePromotionConfig {
    return {
      minCorpusSize: DEFAULT_PROMOTION_MIN_CORPUS_SIZE,
      minSettledRuns: DEFAULT_PROMOTION_MIN_SETTLED_RUNS,
      minApprovalRate: DEFAULT_PROMOTION_MIN_APPROVAL_RATE,
      minVerifiedRate: DEFAULT_PROMOTION_MIN_VERIFIED_RATE,
      recentZeroFailureStreak: DEFAULT_PROMOTION_RECENT_ZERO_FAILURE_STREAK,
      postDemotionCooldownHours: DEFAULT_PROMOTION_POST_DEMOTION_COOLDOWN_HOURS,
      lookbackWindowDays: DEFAULT_LOOKBACK_WINDOW_DAYS,
    };
  }

  public static getDefaultDetectorConfig(): DetectorNoiseTuningConfig {
    return {
      minVerdictCorpusSize: DEFAULT_DETECTOR_MIN_VERDICT_CORPUS_SIZE,
      lookbackWindowDays: DEFAULT_LOOKBACK_WINDOW_DAYS,
      tightenDismissRateThreshold: DEFAULT_DETECTOR_TIGHTEN_DISMISS_RATE,
      suppressDismissRateThreshold: DEFAULT_DETECTOR_SUPPRESS_DISMISS_RATE,
      recoveryDismissRateThreshold: DEFAULT_DETECTOR_RECOVERY_DISMISS_RATE,
      minSensitivityMultiplier: DEFAULT_DETECTOR_MIN_SENSITIVITY_MULTIPLIER,
      maxSensitivityMultiplier: DEFAULT_DETECTOR_MAX_SENSITIVITY_MULTIPLIER,
      tightenStep: DEFAULT_DETECTOR_TIGHTEN_STEP,
      recoveryDecayPerDay: DEFAULT_DETECTOR_RECOVERY_DECAY_PER_DAY,
      suppressionAutoReleaseDays:
        DEFAULT_DETECTOR_SUPPRESSION_AUTO_RELEASE_DAYS,
      patternMinDismissals: DEFAULT_DETECTOR_PATTERN_MIN_DISMISSALS,
      maxSuppressedFingerprints: DEFAULT_DETECTOR_MAX_SUPPRESSED_FINGERPRINTS,
    };
  }

  public static getDefaultInvestigationConfig(): AdaptiveInvestigationHealthConfig {
    return {
      minCorpusSize: ADAPTIVE_AUTONOMY_MIN_CORPUS_SIZE,
      minPrecisionRate: DEFAULT_INVESTIGATION_MIN_PRECISION,
      lookbackWindowDays: DEFAULT_LOOKBACK_WINDOW_DAYS,
    };
  }

  public static getDefaultConfig(): AdaptiveAutonomyConfig {
    return {
      demotion: this.getDefaultDemotionConfig(),
      promotion: this.getDefaultPromotionConfig(),
      detector: this.getDefaultDetectorConfig(),
      investigation: this.getDefaultInvestigationConfig(),
    };
  }

  public static resolveDemotionConfig(
    overrides?: Partial<AdaptiveDemotionConfig> | undefined,
  ): AdaptiveDemotionConfig {
    const defaults: AdaptiveDemotionConfig = this.getDefaultDemotionConfig();

    if (!overrides) {
      return defaults;
    }

    return {
      minRuns:
        overrides.minRuns !== undefined
          ? clampPositiveInt(overrides.minRuns, defaults.minRuns)
          : defaults.minRuns,
      minVerifiedRate:
        overrides.minVerifiedRate !== undefined
          ? clampRate(overrides.minVerifiedRate, defaults.minVerifiedRate)
          : defaults.minVerifiedRate,
      hysteresisCooldownHours:
        overrides.hysteresisCooldownHours !== undefined
          ? clampNonNegative(
              overrides.hysteresisCooldownHours,
              defaults.hysteresisCooldownHours,
            )
          : defaults.hysteresisCooldownHours,
      lookbackWindowDays:
        overrides.lookbackWindowDays !== undefined
          ? clampPositiveInt(
              overrides.lookbackWindowDays,
              defaults.lookbackWindowDays,
            )
          : defaults.lookbackWindowDays,
      onlyCountPostChangeRuns:
        overrides.onlyCountPostChangeRuns !== undefined
          ? Boolean(overrides.onlyCountPostChangeRuns)
          : defaults.onlyCountPostChangeRuns,
    };
  }

  public static resolvePromotionConfig(
    overrides?: Partial<AdaptivePromotionConfig> | undefined,
  ): AdaptivePromotionConfig {
    const defaults: AdaptivePromotionConfig = this.getDefaultPromotionConfig();

    if (!overrides) {
      return defaults;
    }

    return {
      minCorpusSize:
        overrides.minCorpusSize !== undefined
          ? clampPositiveInt(overrides.minCorpusSize, defaults.minCorpusSize)
          : defaults.minCorpusSize,
      minSettledRuns:
        overrides.minSettledRuns !== undefined
          ? clampPositiveInt(overrides.minSettledRuns, defaults.minSettledRuns)
          : defaults.minSettledRuns,
      minApprovalRate:
        overrides.minApprovalRate !== undefined
          ? clampRate(overrides.minApprovalRate, defaults.minApprovalRate)
          : defaults.minApprovalRate,
      minVerifiedRate:
        overrides.minVerifiedRate !== undefined
          ? clampRate(overrides.minVerifiedRate, defaults.minVerifiedRate)
          : defaults.minVerifiedRate,
      recentZeroFailureStreak:
        overrides.recentZeroFailureStreak !== undefined
          ? clampNonNegative(
              Math.floor(overrides.recentZeroFailureStreak),
              defaults.recentZeroFailureStreak,
            )
          : defaults.recentZeroFailureStreak,
      postDemotionCooldownHours:
        overrides.postDemotionCooldownHours !== undefined
          ? clampNonNegative(
              overrides.postDemotionCooldownHours,
              defaults.postDemotionCooldownHours,
            )
          : defaults.postDemotionCooldownHours,
      lookbackWindowDays:
        overrides.lookbackWindowDays !== undefined
          ? clampPositiveInt(
              overrides.lookbackWindowDays,
              defaults.lookbackWindowDays,
            )
          : defaults.lookbackWindowDays,
    };
  }

  public static resolveDetectorConfig(
    overrides?: Partial<DetectorNoiseTuningConfig> | undefined,
  ): DetectorNoiseTuningConfig {
    const defaults: DetectorNoiseTuningConfig = this.getDefaultDetectorConfig();

    if (!overrides) {
      return defaults;
    }

    const minSensitivityMultiplier: number =
      overrides.minSensitivityMultiplier !== undefined &&
      Number.isFinite(overrides.minSensitivityMultiplier)
        ? Math.max(1, overrides.minSensitivityMultiplier)
        : defaults.minSensitivityMultiplier;

    const maxSensitivityMultiplier: number =
      overrides.maxSensitivityMultiplier !== undefined &&
      Number.isFinite(overrides.maxSensitivityMultiplier)
        ? Math.max(minSensitivityMultiplier, overrides.maxSensitivityMultiplier)
        : Math.max(minSensitivityMultiplier, defaults.maxSensitivityMultiplier);

    const tightenDismissRateThreshold: number =
      overrides.tightenDismissRateThreshold !== undefined
        ? clampRate(
            overrides.tightenDismissRateThreshold,
            defaults.tightenDismissRateThreshold,
          )
        : defaults.tightenDismissRateThreshold;

    const suppressDismissRateThreshold: number = Math.max(
      tightenDismissRateThreshold,
      overrides.suppressDismissRateThreshold !== undefined
        ? clampRate(
            overrides.suppressDismissRateThreshold,
            defaults.suppressDismissRateThreshold,
          )
        : defaults.suppressDismissRateThreshold,
    );

    const recoveryDismissRateThreshold: number = Math.min(
      tightenDismissRateThreshold,
      overrides.recoveryDismissRateThreshold !== undefined
        ? clampRate(
            overrides.recoveryDismissRateThreshold,
            defaults.recoveryDismissRateThreshold,
          )
        : defaults.recoveryDismissRateThreshold,
    );

    return {
      minVerdictCorpusSize:
        overrides.minVerdictCorpusSize !== undefined
          ? clampPositiveInt(
              overrides.minVerdictCorpusSize,
              defaults.minVerdictCorpusSize,
            )
          : defaults.minVerdictCorpusSize,
      lookbackWindowDays:
        overrides.lookbackWindowDays !== undefined
          ? clampPositiveInt(
              overrides.lookbackWindowDays,
              defaults.lookbackWindowDays,
            )
          : defaults.lookbackWindowDays,
      tightenDismissRateThreshold,
      suppressDismissRateThreshold,
      recoveryDismissRateThreshold,
      minSensitivityMultiplier,
      maxSensitivityMultiplier,
      tightenStep:
        overrides.tightenStep !== undefined
          ? clampNonNegative(overrides.tightenStep, defaults.tightenStep)
          : defaults.tightenStep,
      recoveryDecayPerDay:
        overrides.recoveryDecayPerDay !== undefined
          ? clampNonNegative(
              overrides.recoveryDecayPerDay,
              defaults.recoveryDecayPerDay,
            )
          : defaults.recoveryDecayPerDay,
      suppressionAutoReleaseDays:
        overrides.suppressionAutoReleaseDays !== undefined
          ? clampNonNegative(
              overrides.suppressionAutoReleaseDays,
              defaults.suppressionAutoReleaseDays,
            )
          : defaults.suppressionAutoReleaseDays,
      patternMinDismissals:
        overrides.patternMinDismissals !== undefined
          ? clampPositiveInt(
              overrides.patternMinDismissals,
              defaults.patternMinDismissals,
            )
          : defaults.patternMinDismissals,
      maxSuppressedFingerprints:
        overrides.maxSuppressedFingerprints !== undefined
          ? clampNonNegative(
              Math.floor(overrides.maxSuppressedFingerprints),
              defaults.maxSuppressedFingerprints,
            )
          : defaults.maxSuppressedFingerprints,
    };
  }

  public static resolveInvestigationConfig(
    overrides?: Partial<AdaptiveInvestigationHealthConfig> | undefined,
  ): AdaptiveInvestigationHealthConfig {
    const defaults: AdaptiveInvestigationHealthConfig =
      this.getDefaultInvestigationConfig();

    if (!overrides) {
      return defaults;
    }

    return {
      minCorpusSize:
        overrides.minCorpusSize !== undefined
          ? clampPositiveInt(overrides.minCorpusSize, defaults.minCorpusSize)
          : defaults.minCorpusSize,
      minPrecisionRate:
        overrides.minPrecisionRate !== undefined
          ? clampRate(overrides.minPrecisionRate, defaults.minPrecisionRate)
          : defaults.minPrecisionRate,
      lookbackWindowDays:
        overrides.lookbackWindowDays !== undefined
          ? clampPositiveInt(
              overrides.lookbackWindowDays,
              defaults.lookbackWindowDays,
            )
          : defaults.lookbackWindowDays,
    };
  }

  public static normalizeMode(
    mode: AdaptiveAutonomyModeInput | null | undefined,
  ): AdaptiveAutonomyMode {
    switch (mode) {
      case AdaptiveAutonomyMode.FullAuto:
      case AutoRemediationExecutionMode.FullAuto:
        return AdaptiveAutonomyMode.FullAuto;
      case AdaptiveAutonomyMode.BypassApproval:
        return AdaptiveAutonomyMode.BypassApproval;
      case AdaptiveAutonomyMode.Automatic:
        return AdaptiveAutonomyMode.Automatic;
      case AdaptiveAutonomyMode.WithoutAsking:
        return AdaptiveAutonomyMode.WithoutAsking;
      case AdaptiveAutonomyMode.AskForApproval:
        return AdaptiveAutonomyMode.AskForApproval;
      case AdaptiveAutonomyMode.RequireApproval:
        return AdaptiveAutonomyMode.RequireApproval;
      case AdaptiveAutonomyMode.Suggest:
      case AutoRemediationExecutionMode.Suggest:
      default:
        // Unknown modes fail safe to approval-gated Suggest.
        return AdaptiveAutonomyMode.Suggest;
    }
  }

  public static isAutonomousMode(
    mode: AdaptiveAutonomyModeInput | null | undefined,
  ): boolean {
    const normalized: AdaptiveAutonomyMode = this.normalizeMode(mode);

    return (
      normalized === AdaptiveAutonomyMode.FullAuto ||
      normalized === AdaptiveAutonomyMode.BypassApproval ||
      normalized === AdaptiveAutonomyMode.Automatic ||
      normalized === AdaptiveAutonomyMode.WithoutAsking
    );
  }

  public static isApprovalGatedMode(
    mode: AdaptiveAutonomyModeInput | null | undefined,
  ): boolean {
    return !this.isAutonomousMode(mode);
  }

  /*
   * Safe demotion target in the caller's mode family:
   *   FullAuto / WithoutAsking -> Suggest (AutoRemediationRule's approval-gated mode)
   *   BypassApproval           -> AskForApproval
   *   Automatic                -> RequireApproval
   */
  public static getDemotedMode(
    mode: AdaptiveAutonomyModeInput | null | undefined,
  ): AdaptiveAutonomyMode {
    const normalized: AdaptiveAutonomyMode = this.normalizeMode(mode);

    switch (normalized) {
      case AdaptiveAutonomyMode.BypassApproval:
        return AdaptiveAutonomyMode.AskForApproval;
      case AdaptiveAutonomyMode.Automatic:
        return AdaptiveAutonomyMode.RequireApproval;
      case AdaptiveAutonomyMode.FullAuto:
      case AdaptiveAutonomyMode.WithoutAsking:
      case AdaptiveAutonomyMode.Suggest:
        return AdaptiveAutonomyMode.Suggest;
      case AdaptiveAutonomyMode.AskForApproval:
        return AdaptiveAutonomyMode.AskForApproval;
      case AdaptiveAutonomyMode.RequireApproval:
        return AdaptiveAutonomyMode.RequireApproval;
    }
  }

  // Postgres wire value for AutoRemediationRule.executionMode when demoted.
  public static getDemotedExecutionMode(): AutoRemediationExecutionMode {
    return AutoRemediationExecutionMode.Suggest;
  }

  public static getPromotedMode(
    mode: AdaptiveAutonomyModeInput | null | undefined,
  ): AdaptiveAutonomyMode {
    const normalized: AdaptiveAutonomyMode = this.normalizeMode(mode);

    switch (normalized) {
      case AdaptiveAutonomyMode.AskForApproval:
        return AdaptiveAutonomyMode.BypassApproval;
      case AdaptiveAutonomyMode.RequireApproval:
        return AdaptiveAutonomyMode.Automatic;
      case AdaptiveAutonomyMode.Suggest:
      default:
        return AdaptiveAutonomyMode.FullAuto;
    }
  }

  public static clampSensitivityMultiplier(
    value: number,
    min: number = DEFAULT_DETECTOR_MIN_SENSITIVITY_MULTIPLIER,
    max: number = DEFAULT_DETECTOR_MAX_SENSITIVITY_MULTIPLIER,
  ): number {
    const safeMin: number = Number.isFinite(min) ? Math.max(1, min) : 1;
    const safeMax: number = Number.isFinite(max)
      ? Math.max(safeMin, max)
      : Math.max(safeMin, DEFAULT_DETECTOR_MAX_SENSITIVITY_MULTIPLIER);

    if (!Number.isFinite(value)) {
      return safeMin;
    }

    return roundToTwoDecimals(Math.min(safeMax, Math.max(safeMin, value)));
  }

  /*
   * Evaluates whether an autonomous rule should be auto-demoted back to
   * approval-gated execution.
   *
   * Flapping protection (hysteresis):
   *   1. Cooldown window: if the rule was demoted within
   *      `hysteresisCooldownHours` of `now`, hold steady.
   *   2. Post-change isolation: when `onlyCountPostChangeRuns` is enabled,
   *      only outcomes occurring strictly after the latest prior demotion or
   *      manual mode change are evaluated, so manually re-enabling FullAuto
   *      after fixing a runbook does not immediately re-trip on stale failures.
   *   3. Sample-size floor: strictly requires `settledRuns >= minRuns`
   *      (Verified + Failed only; Pending and Skipped never inflate or
   *      deflate the denominator).
   */
  public static evaluateRuleDemotion(input: {
    ruleId: string;
    ruleName: string;
    projectId: string;
    currentMode: AdaptiveAutonomyModeInput;
    outcomes: ReadonlyArray<RuleRunOutcome>;
    previousState?: AdaptiveRuleHysteresisState | null | undefined;
    now: Date;
    config?: Partial<AdaptiveDemotionConfig> | undefined;
  }): RuleDemotionEvaluation {
    const config: AdaptiveDemotionConfig = this.resolveDemotionConfig(
      input.config,
    );
    const currentMode: AdaptiveAutonomyMode = this.normalizeMode(
      input.currentMode,
    );
    const targetMode: AdaptiveAutonomyMode = this.getDemotedMode(currentMode);
    const nowMs: number = input.now.getTime();

    const baseWindowStartMs: number =
      nowMs - config.lookbackWindowDays * DAY_IN_MS;
    const lastDemotedMs: number | null = toTimestamp(
      input.previousState?.lastDemotedAt,
    );
    const lastModeChangedMs: number | null = toTimestamp(
      input.previousState?.lastModeChangedAt,
    );
    const lastPromotedMs: number | null = toTimestamp(
      input.previousState?.lastPromotedAt,
    );

    let effectiveWindowStartMs: number = baseWindowStartMs;

    if (config.onlyCountPostChangeRuns) {
      const latestChangeMs: number | null = [
        lastDemotedMs,
        lastModeChangedMs,
        lastPromotedMs,
      ].reduce((acc: number | null, ts: number | null): number | null => {
        if (ts === null) {
          return acc;
        }

        return acc === null ? ts : Math.max(acc, ts);
      }, null);

      if (latestChangeMs !== null && latestChangeMs > effectiveWindowStartMs) {
        effectiveWindowStartMs = latestChangeMs;
      }
    }

    const effectiveWindowStart: Date = new Date(effectiveWindowStartMs);

    const cooldownAnchorMs: number | null =
      lastDemotedMs !== null && lastModeChangedMs !== null
        ? Math.max(lastDemotedMs, lastModeChangedMs)
        : lastDemotedMs ?? lastModeChangedMs;

    const cooldownDurationMs: number =
      config.hysteresisCooldownHours * HOUR_IN_MS;
    const cooldownEndsAt: Date | null =
      cooldownAnchorMs !== null && cooldownDurationMs > 0
        ? new Date(cooldownAnchorMs + cooldownDurationMs)
        : null;
    const inCooldown: boolean = Boolean(
      cooldownEndsAt !== null && nowMs < cooldownEndsAt.getTime(),
    );

    let verifiedCount: number = 0;
    let failedCount: number = 0;
    let pendingCount: number = 0;
    let skippedCount: number = 0;

    const settledChronological: Array<{
      executedAtMs: number;
      kind: "verified" | "failed";
    }> = [];

    for (const outcome of input.outcomes) {
      const executedAtMs: number | null = toTimestamp(outcome.executedAt);

      if (
        executedAtMs === null ||
        executedAtMs > nowMs ||
        executedAtMs < effectiveWindowStartMs
      ) {
        continue;
      }

      // Strictly after a prior mode change boundary when post-change isolation applies.
      if (
        config.onlyCountPostChangeRuns &&
        effectiveWindowStartMs > baseWindowStartMs &&
        executedAtMs <= effectiveWindowStartMs
      ) {
        continue;
      }

      if (!isExecutedStatus(outcome.status)) {
        continue;
      }

      const kind: SettledOutcomeKind = classifyRunVerification(outcome);

      if (kind === "verified") {
        verifiedCount++;
        settledChronological.push({ executedAtMs, kind: "verified" });
      } else if (kind === "failed") {
        failedCount++;
        settledChronological.push({ executedAtMs, kind: "failed" });
      } else if (kind === "pending") {
        pendingCount++;
      } else if (kind === "skipped") {
        skippedCount++;
      }
    }

    settledChronological.sort(
      (
        a: { executedAtMs: number; kind: "verified" | "failed" },
        b: { executedAtMs: number; kind: "verified" | "failed" },
      ): number => {
        return b.executedAtMs - a.executedAtMs;
      },
    );

    let consecutiveRecentFailures: number = 0;

    for (const entry of settledChronological) {
      if (entry.kind === "failed") {
        consecutiveRecentFailures++;
      } else {
        break;
      }
    }

    const settledRuns: number = verifiedCount + failedCount;
    const verifiedFixedRate: number | null =
      settledRuns === 0 ? null : verifiedCount / settledRuns;
    const sampleTooSmall: boolean = settledRuns < config.minRuns;

    const baseResult: Omit<RuleDemotionEvaluation, "shouldDemote" | "reason"> =
      {
        ruleId: input.ruleId,
        ruleName: input.ruleName,
        projectId: input.projectId,
        currentMode,
        targetMode,
        targetExecutionMode: this.getDemotedExecutionMode(),
        sampleTooSmall,
        inCooldown,
        cooldownEndsAt,
        verifiedCount,
        failedCount,
        pendingCount,
        skippedCount,
        settledRuns,
        verifiedFixedRate,
        consecutiveRecentFailures,
        safetyFloorRate: config.minVerifiedRate,
        minRunsRequired: config.minRuns,
        lookbackWindowDays: config.lookbackWindowDays,
        effectiveWindowStart,
      };

    if (!this.isAutonomousMode(currentMode)) {
      return {
        ...baseResult,
        shouldDemote: false,
        reason: AdaptiveRuleDemotionReason.AlreadyApprovalGated,
      };
    }

    if (inCooldown) {
      return {
        ...baseResult,
        shouldDemote: false,
        reason: AdaptiveRuleDemotionReason.CooldownActive,
      };
    }

    if (sampleTooSmall || verifiedFixedRate === null) {
      return {
        ...baseResult,
        shouldDemote: false,
        reason: AdaptiveRuleDemotionReason.InsufficientSample,
      };
    }

    if (verifiedFixedRate < config.minVerifiedRate) {
      return {
        ...baseResult,
        shouldDemote: true,
        reason: AdaptiveRuleDemotionReason.DemoteBelowSafetyFloor,
      };
    }

    return {
      ...baseResult,
      shouldDemote: false,
      reason: AdaptiveRuleDemotionReason.HealthyVerifiedRate,
    };
  }

  /*
   * Evaluates whether an approval-gated rule has earned a recommendation to
   * promote to autonomous execution.
   *
   * Requires ALL of:
   *   - Rule is currently approval-gated (Suggest / AskForApproval / RequireApproval).
   *   - Not within post-demotion cooldown (`postDemotionCooldownHours`).
   *   - Decided suggestions (Approved + Dismissed) >= `minCorpusSize` (default 20).
   *   - Settled executions (Verified + Failed) >= `minSettledRuns` (default 10).
   *   - Zero failures among the newest `recentZeroFailureStreak` settled runs.
   *   - Approval rate >= `minApprovalRate` (default 90%).
   *   - Verified-fixed rate >= `minVerifiedRate` (default 85%).
   */
  public static evaluateRulePromotionReadiness(input: {
    ruleId: string;
    ruleName: string;
    projectId: string;
    currentMode: AdaptiveAutonomyModeInput;
    outcomes: ReadonlyArray<RuleRunOutcome>;
    previousState?: AdaptiveRuleHysteresisState | null | undefined;
    now: Date;
    config?: Partial<AdaptivePromotionConfig> | undefined;
  }): RulePromotionEvaluation {
    const config: AdaptivePromotionConfig = this.resolvePromotionConfig(
      input.config,
    );
    const currentMode: AdaptiveAutonomyMode = this.normalizeMode(
      input.currentMode,
    );
    const recommendedMode: AdaptiveAutonomyMode =
      this.getPromotedMode(currentMode);
    const nowMs: number = input.now.getTime();
    const baseWindowStartMs: number =
      nowMs - config.lookbackWindowDays * DAY_IN_MS;

    const lastDemotedMs: number | null = toTimestamp(
      input.previousState?.lastDemotedAt,
    );
    const postDemotionCooldownMs: number =
      config.postDemotionCooldownHours * HOUR_IN_MS;
    const cooldownEndsAt: Date | null =
      lastDemotedMs !== null && postDemotionCooldownMs > 0
        ? new Date(lastDemotedMs + postDemotionCooldownMs)
        : null;
    const inPostDemotionCooldown: boolean = Boolean(
      cooldownEndsAt !== null && nowMs < cooldownEndsAt.getTime(),
    );

    /*
     * Only evaluate runs strictly after any prior demotion so pre-demotion
     * history can never promote a recently demoted rule.
     */
    const effectiveWindowStartMs: number =
      lastDemotedMs !== null && lastDemotedMs > baseWindowStartMs
        ? lastDemotedMs
        : baseWindowStartMs;

    let approvedCount: number = 0;
    let dismissedCount: number = 0;
    let verifiedCount: number = 0;
    let failedCount: number = 0;

    const settledChronological: Array<{
      executedAtMs: number;
      kind: "verified" | "failed";
    }> = [];

    for (const outcome of input.outcomes) {
      const executedAtMs: number | null = toTimestamp(outcome.executedAt);

      if (
        executedAtMs === null ||
        executedAtMs > nowMs ||
        executedAtMs < effectiveWindowStartMs
      ) {
        continue;
      }

      if (
        lastDemotedMs !== null &&
        effectiveWindowStartMs === lastDemotedMs &&
        executedAtMs <= lastDemotedMs
      ) {
        continue;
      }

      if (outcome.status === AutoRemediationSuggestionStatus.Approved) {
        approvedCount++;
      } else if (outcome.status === AutoRemediationSuggestionStatus.Dismissed) {
        dismissedCount++;
      }

      if (isExecutedStatus(outcome.status)) {
        const kind: SettledOutcomeKind = classifyRunVerification(outcome);

        if (kind === "verified") {
          verifiedCount++;
          settledChronological.push({ executedAtMs, kind: "verified" });
        } else if (kind === "failed") {
          failedCount++;
          settledChronological.push({ executedAtMs, kind: "failed" });
        }
      }
    }

    settledChronological.sort(
      (
        a: { executedAtMs: number; kind: "verified" | "failed" },
        b: { executedAtMs: number; kind: "verified" | "failed" },
      ): number => {
        return b.executedAtMs - a.executedAtMs;
      },
    );

    let recentVerifiedStreak: number = 0;

    for (const entry of settledChronological) {
      if (entry.kind === "verified") {
        recentVerifiedStreak++;
      } else {
        break;
      }
    }

    const streakWindow: Array<{
      executedAtMs: number;
      kind: "verified" | "failed";
    }> = settledChronological.slice(0, config.recentZeroFailureStreak);
    const recentFailuresInStreakWindow: number = streakWindow.filter(
      (entry: {
        executedAtMs: number;
        kind: "verified" | "failed";
      }): boolean => {
        return entry.kind === "failed";
      },
    ).length;

    const decidedCount: number = approvedCount + dismissedCount;
    const approvalRate: number | null =
      decidedCount === 0 ? null : approvedCount / decidedCount;
    const settledRuns: number = verifiedCount + failedCount;
    const verifiedFixedRate: number | null =
      settledRuns === 0 ? null : verifiedCount / settledRuns;

    const sampleTooSmall: boolean =
      decidedCount < config.minCorpusSize ||
      settledRuns < config.minSettledRuns;

    // Deterministic confidence score in [0, 1] reflecting sample depth and rates.
    const corpusFactor: number = Math.min(
      1,
      decidedCount / Math.max(1, config.minCorpusSize),
    );
    const settledFactor: number = Math.min(
      1,
      settledRuns / Math.max(1, config.minSettledRuns),
    );
    const rawConfidence: number =
      approvalRate !== null && verifiedFixedRate !== null
        ? approvalRate *
          verifiedFixedRate *
          Math.min(corpusFactor, settledFactor)
        : 0;
    const confidenceScore: number = roundToTwoDecimals(rawConfidence);

    const baseResult: Omit<
      RulePromotionEvaluation,
      "isReadyForPromotion" | "reason"
    > = {
      ruleId: input.ruleId,
      ruleName: input.ruleName,
      projectId: input.projectId,
      currentMode,
      recommendedMode,
      sampleTooSmall,
      inPostDemotionCooldown,
      cooldownEndsAt,
      approvedCount,
      dismissedCount,
      decidedCount,
      approvalRate,
      verifiedCount,
      failedCount,
      settledRuns,
      verifiedFixedRate,
      recentVerifiedStreak,
      recentFailuresInStreakWindow,
      confidenceScore,
      lookbackWindowDays: config.lookbackWindowDays,
    };

    if (this.isAutonomousMode(currentMode)) {
      return {
        ...baseResult,
        isReadyForPromotion: false,
        reason: AdaptiveRulePromotionReason.AlreadyAutonomous,
      };
    }

    if (inPostDemotionCooldown) {
      return {
        ...baseResult,
        isReadyForPromotion: false,
        reason: AdaptiveRulePromotionReason.PostDemotionCooldown,
      };
    }

    if (sampleTooSmall || approvalRate === null || verifiedFixedRate === null) {
      return {
        ...baseResult,
        isReadyForPromotion: false,
        reason: AdaptiveRulePromotionReason.InsufficientSample,
      };
    }

    if (
      config.recentZeroFailureStreak > 0 &&
      (recentFailuresInStreakWindow > 0 ||
        recentVerifiedStreak < config.recentZeroFailureStreak)
    ) {
      return {
        ...baseResult,
        isReadyForPromotion: false,
        reason: AdaptiveRulePromotionReason.RecentRegressionStreak,
      };
    }

    if (approvalRate < config.minApprovalRate) {
      return {
        ...baseResult,
        isReadyForPromotion: false,
        reason: AdaptiveRulePromotionReason.ApprovalRateBelowThreshold,
      };
    }

    if (verifiedFixedRate < config.minVerifiedRate) {
      return {
        ...baseResult,
        isReadyForPromotion: false,
        reason: AdaptiveRulePromotionReason.VerifiedRateBelowThreshold,
      };
    }

    return {
      ...baseResult,
      isReadyForPromotion: true,
      reason: AdaptiveRulePromotionReason.ReadyForPromotion,
    };
  }

  /*
   * Evaluates per-(projectId, insightType) AIInsight human dismiss rates to
   * compute bounded detector threshold sensitivity multipliers, suppression
   * flags, chronically dismissed fingerprint suppressions, and recovery decay.
   *
   * Idempotent: re-evaluating at the same `now` with identical verdicts and
   * previous state yields the exact same output.
   */
  public static evaluateDetectorNoiseTuning(input: {
    projectId: string;
    insightType: AIInsightType;
    verdicts: ReadonlyArray<DetectorVerdictRecord>;
    previousTuning?: DetectorNoiseTuningState | null | undefined;
    now: Date;
    config?: Partial<DetectorNoiseTuningConfig> | undefined;
  }): DetectorNoiseTuningEvaluation {
    const config: DetectorNoiseTuningConfig = this.resolveDetectorConfig(
      input.config,
    );
    const nowMs: number = input.now.getTime();
    const windowStartMs: number = nowMs - config.lookbackWindowDays * DAY_IN_MS;

    const previousMultiplier: number =
      input.previousTuning !== null && input.previousTuning !== undefined
        ? this.clampSensitivityMultiplier(
            input.previousTuning.sensitivityMultiplier,
            config.minSensitivityMultiplier,
            config.maxSensitivityMultiplier,
          )
        : config.minSensitivityMultiplier;
    const wasSuppressed: boolean = Boolean(input.previousTuning?.suppressed);
    const previousEvaluatedMs: number | null = toTimestamp(
      input.previousTuning?.lastEvaluatedAt,
    );
    const previousTightenedMs: number | null = toTimestamp(
      input.previousTuning?.lastTightenedAt,
    );
    const previousLastVerdictMs: number | null = toTimestamp(
      input.previousTuning?.lastVerdictAt,
    );

    let confirmedCount: number = 0;
    let dismissedCount: number = 0;
    let newestVerdictMs: number | null = null;

    const fingerprintCounts: Map<
      string,
      { confirmed: number; dismissed: number }
    > = new Map();

    for (const record of input.verdicts) {
      const verdictAtMs: number | null = toTimestamp(record.verdictAt);

      if (
        verdictAtMs === null ||
        verdictAtMs > nowMs ||
        verdictAtMs < windowStartMs
      ) {
        continue;
      }

      if (
        record.verdict !== AIInsightHumanVerdict.Confirmed &&
        record.verdict !== AIInsightHumanVerdict.Dismissed
      ) {
        continue;
      }

      if (record.verdict === AIInsightHumanVerdict.Confirmed) {
        confirmedCount++;
      } else {
        dismissedCount++;
      }

      if (newestVerdictMs === null || verdictAtMs > newestVerdictMs) {
        newestVerdictMs = verdictAtMs;
      }

      const fingerprint: string = (record.fingerprint || "").trim();

      if (fingerprint) {
        const entry: { confirmed: number; dismissed: number } =
          fingerprintCounts.get(fingerprint) || {
            confirmed: 0,
            dismissed: 0,
          };

        if (record.verdict === AIInsightHumanVerdict.Confirmed) {
          entry.confirmed++;
        } else {
          entry.dismissed++;
        }

        fingerprintCounts.set(fingerprint, entry);
      }
    }

    // Identify chronically dismissed specific noise patterns (fingerprints).
    const suppressedFingerprints: Array<string> = Array.from(
      fingerprintCounts.entries(),
    )
      .filter(
        ([, counts]: [
          string,
          { confirmed: number; dismissed: number },
        ]): boolean => {
          const total: number = counts.confirmed + counts.dismissed;

          if (counts.dismissed < config.patternMinDismissals || total === 0) {
            return false;
          }

          return (
            counts.dismissed / total >= config.suppressDismissRateThreshold
          );
        },
      )
      .sort(
        (
          a: [string, { confirmed: number; dismissed: number }],
          b: [string, { confirmed: number; dismissed: number }],
        ): number => {
          if (b[1].dismissed !== a[1].dismissed) {
            return b[1].dismissed - a[1].dismissed;
          }

          return a[0].localeCompare(b[0]);
        },
      )
      .slice(0, config.maxSuppressedFingerprints)
      .map(
        ([fingerprint]: [
          string,
          { confirmed: number; dismissed: number },
        ]): string => {
          return fingerprint;
        },
      );

    const totalVerdicts: number = confirmedCount + dismissedCount;
    const dismissRate: number | null =
      totalVerdicts === 0 ? null : dismissedCount / totalVerdicts;
    const sampleTooSmall: boolean = totalVerdicts < config.minVerdictCorpusSize;

    const elapsedDaysFromLastEval: number =
      previousEvaluatedMs !== null && nowMs > previousEvaluatedMs
        ? (nowMs - previousEvaluatedMs) / DAY_IN_MS
        : 0;

    const lastTightenedOrVerdictMs: number | null =
      previousTightenedMs ?? previousLastVerdictMs ?? newestVerdictMs;
    const daysSinceLastNoise: number =
      lastTightenedOrVerdictMs !== null && nowMs > lastTightenedOrVerdictMs
        ? (nowMs - lastTightenedOrVerdictMs) / DAY_IN_MS
        : 0;

    let sensitivityMultiplier: number = previousMultiplier;
    let suppressed: boolean = wasSuppressed;
    let action: DetectorNoiseTuningAction = DetectorNoiseTuningAction.Baseline;
    let lastTightenedAt: Date | null =
      previousTightenedMs !== null ? new Date(previousTightenedMs) : null;

    if (sampleTooSmall || dismissRate === null) {
      if (wasSuppressed) {
        if (daysSinceLastNoise >= config.suppressionAutoReleaseDays) {
          /*
           * Auto-release bounded suppression after quiet period and step
           * multiplier down so the detector can safely re-sample telemetry.
           */
          suppressed = false;
          const decayAmount: number = Math.max(
            config.tightenStep,
            config.recoveryDecayPerDay * Math.max(elapsedDaysFromLastEval, 1),
          );
          sensitivityMultiplier = this.clampSensitivityMultiplier(
            previousMultiplier - decayAmount,
            config.minSensitivityMultiplier,
            config.maxSensitivityMultiplier,
          );
          action = DetectorNoiseTuningAction.ReleaseSuppression;
        } else {
          suppressed = true;
          sensitivityMultiplier = previousMultiplier;
          action = DetectorNoiseTuningAction.HoldSuppressed;
        }
      } else if (previousMultiplier > config.minSensitivityMultiplier) {
        if (elapsedDaysFromLastEval > 0) {
          const decayAmount: number =
            config.recoveryDecayPerDay * elapsedDaysFromLastEval;
          sensitivityMultiplier = this.clampSensitivityMultiplier(
            previousMultiplier - decayAmount,
            config.minSensitivityMultiplier,
            config.maxSensitivityMultiplier,
          );
          action =
            sensitivityMultiplier < previousMultiplier
              ? DetectorNoiseTuningAction.Recover
              : DetectorNoiseTuningAction.InsufficientData;
        } else {
          sensitivityMultiplier = previousMultiplier;
          action = DetectorNoiseTuningAction.InsufficientData;
        }
      } else {
        suppressed = false;
        sensitivityMultiplier = config.minSensitivityMultiplier;
        action = DetectorNoiseTuningAction.InsufficientData;
      }
    } else if (dismissRate >= config.suppressDismissRateThreshold) {
      suppressed = true;
      sensitivityMultiplier = this.clampSensitivityMultiplier(
        config.maxSensitivityMultiplier,
        config.minSensitivityMultiplier,
        config.maxSensitivityMultiplier,
      );
      lastTightenedAt = input.now;
      action = DetectorNoiseTuningAction.Suppress;
    } else if (dismissRate >= config.tightenDismissRateThreshold) {
      suppressed = false;
      const span: number = Math.max(
        0.0001,
        config.suppressDismissRateThreshold -
          config.tightenDismissRateThreshold,
      );
      const ratio: number = Math.min(
        1,
        Math.max(0, (dismissRate - config.tightenDismissRateThreshold) / span),
      );
      const minTightened: number = Math.min(
        config.maxSensitivityMultiplier,
        config.minSensitivityMultiplier + config.tightenStep,
      );
      const targetMultiplier: number = this.clampSensitivityMultiplier(
        minTightened + ratio * (config.maxSensitivityMultiplier - minTightened),
        config.minSensitivityMultiplier,
        config.maxSensitivityMultiplier,
      );

      if (targetMultiplier >= previousMultiplier) {
        sensitivityMultiplier = targetMultiplier;
        lastTightenedAt = input.now;
        action = DetectorNoiseTuningAction.Tighten;
      } else if (elapsedDaysFromLastEval > 0) {
        // Noise eased slightly while still above tighten floor: decay gently toward target.
        const decayed: number = Math.max(
          targetMultiplier,
          previousMultiplier -
            config.recoveryDecayPerDay * elapsedDaysFromLastEval,
        );
        sensitivityMultiplier = this.clampSensitivityMultiplier(
          decayed,
          config.minSensitivityMultiplier,
          config.maxSensitivityMultiplier,
        );
        action =
          sensitivityMultiplier < previousMultiplier
            ? DetectorNoiseTuningAction.Recover
            : DetectorNoiseTuningAction.Tighten;
      } else {
        sensitivityMultiplier = previousMultiplier;
        action = DetectorNoiseTuningAction.Tighten;
      }
    } else if (dismissRate <= config.recoveryDismissRateThreshold) {
      suppressed = false;

      if (previousMultiplier > config.minSensitivityMultiplier) {
        /*
         * When evaluated with elapsed time, decay proportionally by
         * recoveryDecayPerDay; if caller did not pass lastEvaluatedAt (fresh
         * previous state), apply one bounded daily recovery step.
         */
        const effectiveDays: number =
          previousEvaluatedMs === null ? 1 : elapsedDaysFromLastEval;
        const decayAmount: number = config.recoveryDecayPerDay * effectiveDays;
        sensitivityMultiplier = this.clampSensitivityMultiplier(
          previousMultiplier - decayAmount,
          config.minSensitivityMultiplier,
          config.maxSensitivityMultiplier,
        );
        action =
          sensitivityMultiplier < previousMultiplier || wasSuppressed
            ? DetectorNoiseTuningAction.Recover
            : DetectorNoiseTuningAction.Baseline;
      } else {
        sensitivityMultiplier = config.minSensitivityMultiplier;
        action = wasSuppressed
          ? DetectorNoiseTuningAction.Recover
          : DetectorNoiseTuningAction.Baseline;
      }
    } else {
      /*
       * Hysteresis deadband: recoveryDismissRateThreshold < dismissRate <
       * tightenDismissRateThreshold. Lift suppression if previously
       * suppressed (noise fell below 50%), and hold the current multiplier
       * steady to prevent boundary oscillation.
       */
      suppressed = false;
      sensitivityMultiplier = previousMultiplier;
      action = wasSuppressed
        ? DetectorNoiseTuningAction.ReleaseSuppression
        : previousMultiplier > config.minSensitivityMultiplier
          ? DetectorNoiseTuningAction.HoldHysteresis
          : DetectorNoiseTuningAction.Baseline;
    }

    const previousFingerprints: Array<string> =
      input.previousTuning?.suppressedFingerprints || [];
    const fingerprintsChanged: boolean =
      previousFingerprints.length !== suppressedFingerprints.length ||
      previousFingerprints.some((fp: string, idx: number): boolean => {
        return fp !== suppressedFingerprints[idx];
      });

    const changed: boolean =
      sensitivityMultiplier !== previousMultiplier ||
      suppressed !== wasSuppressed ||
      fingerprintsChanged;

    return {
      projectId: input.projectId,
      insightType: input.insightType,
      action,
      sampleTooSmall,
      confirmedCount,
      dismissedCount,
      totalVerdicts,
      dismissRate,
      previousSensitivityMultiplier: previousMultiplier,
      sensitivityMultiplier,
      wasSuppressed,
      suppressed,
      suppressedFingerprints,
      changed,
      lookbackWindowDays: config.lookbackWindowDays,
      evaluatedAt: input.now,
      lastVerdictAt:
        newestVerdictMs !== null
          ? new Date(newestVerdictMs)
          : previousLastVerdictMs !== null
            ? new Date(previousLastVerdictMs)
            : null,
      lastTightenedAt,
    };
  }

  /*
   * Evaluates rolling investigation root-cause precision from AIRun.autoGrade,
   * respecting MINIMUM_TRUSTWORTHY_CORPUS_SIZE.
   */
  public static evaluateProjectInvestigationHealth(input: {
    projectId: string;
    grades: ReadonlyArray<InvestigationGradeRecord>;
    now: Date;
    config?: Partial<AdaptiveInvestigationHealthConfig> | undefined;
  }): InvestigationHealthEvaluation {
    const config: AdaptiveInvestigationHealthConfig =
      this.resolveInvestigationConfig(input.config);
    const nowMs: number = input.now.getTime();
    const windowStartMs: number = nowMs - config.lookbackWindowDays * DAY_IN_MS;

    let matchCount: number = 0;
    let partialCount: number = 0;
    let mismatchCount: number = 0;

    for (const record of input.grades) {
      const gradedAtMs: number | null = toTimestamp(record.gradedAt);

      if (
        gradedAtMs === null ||
        gradedAtMs > nowMs ||
        gradedAtMs < windowStartMs
      ) {
        continue;
      }

      if (record.autoGrade === AIRunAutoGrade.Match) {
        matchCount++;
      } else if (record.autoGrade === AIRunAutoGrade.Partial) {
        partialCount++;
      } else if (record.autoGrade === AIRunAutoGrade.Mismatch) {
        mismatchCount++;
      }
    }

    const gradedCount: number = matchCount + partialCount + mismatchCount;
    const precisionRate: number | null =
      gradedCount === 0 ? null : matchCount / gradedCount;
    const sampleTooSmall: boolean = gradedCount < config.minCorpusSize;
    const belowSafetyFloor: boolean =
      !sampleTooSmall &&
      precisionRate !== null &&
      precisionRate < config.minPrecisionRate;

    return {
      projectId: input.projectId,
      matchCount,
      partialCount,
      mismatchCount,
      gradedCount,
      precisionRate,
      sampleTooSmall,
      belowSafetyFloor,
      safetyFloorRate: config.minPrecisionRate,
      minCorpusSize: config.minCorpusSize,
      lookbackWindowDays: config.lookbackWindowDays,
    };
  }

  /*
   * Builds a structured owner notification and audit/timeline note payload
   * when an autonomous rule is demoted back to approval-gated mode.
   */
  public static buildDemotionOwnerNotification(input: {
    evaluation: RuleDemotionEvaluation;
    projectName?: string | undefined;
    dashboardPath?: string | undefined;
  }): AdaptiveAutonomyOwnerNotification {
    const { evaluation } = input;
    const safeRuleName: string = sanitizeLabel(
      evaluation.ruleName,
      "AI Remediation Rule",
    );
    const safeProjectName: string | undefined = input.projectName
      ? sanitizeLabel(input.projectName, "")
      : undefined;
    const rateLabel: string = formatPercent(evaluation.verifiedFixedRate);
    const floorLabel: string = formatPercent(evaluation.safetyFloorRate);
    const dashboardPath: string =
      input.dashboardPath || "incidents/ai/settings";

    const subjectPrefix: string = safeProjectName
      ? `[OneUptime AI · ${safeProjectName}]`
      : "[OneUptime AI]";
    const subject: string = `${subjectPrefix} Auto-remediation rule "${safeRuleName}" demoted to approval-required (${rateLabel} verified)`;

    const summaryText: string =
      `OneUptime AI automatically switched rule "${safeRuleName}" from ${evaluation.currentMode} to ${evaluation.targetMode} (approval required) ` +
      `because its rolling ${evaluation.lookbackWindowDays}-day verified-fixed rate dropped to ${rateLabel} ` +
      `(${evaluation.verifiedCount} verified, ${evaluation.failedCount} failed across ${evaluation.settledRuns} settled runs), ` +
      `below the ${floorLabel} safety floor. Future matches will propose fixes for one-click approval until an admin reviews the rule and re-enables autonomous execution.`;

    const auditLines: Array<string> = [
      `**Adaptive Autonomy Policy: Rule Demoted to Approval Required**`,
      "",
      `- **Rule:** ${safeRuleName} (\`${evaluation.ruleId}\`)`,
      `- **Mode change:** \`${evaluation.currentMode}\` -> \`${evaluation.targetMode}\``,
      `- **Rolling verified-fixed rate (${evaluation.lookbackWindowDays}d):** ${rateLabel} (${evaluation.verifiedCount}/${evaluation.settledRuns} verified, ${evaluation.failedCount} failed)`,
      `- **Safety floor:** ${floorLabel} (minimum ${evaluation.minRunsRequired} settled runs)`,
    ];

    if (evaluation.consecutiveRecentFailures > 0) {
      auditLines.push(
        `- **Recent consecutive failures:** ${evaluation.consecutiveRecentFailures}`,
      );
    }

    auditLines.push(
      "",
      "Matches will now propose remediations for human approval. Review recent failed runs before re-enabling autonomous mode.",
    );

    return {
      type: "rule_auto_demoted",
      severity: "warning",
      projectId: evaluation.projectId,
      ...(safeProjectName ? { projectName: safeProjectName } : {}),
      ruleId: evaluation.ruleId,
      ruleName: safeRuleName,
      previousMode: evaluation.currentMode,
      newMode: evaluation.targetMode,
      newExecutionMode: evaluation.targetExecutionMode,
      subject,
      summaryText,
      auditMarkdown: auditLines.join("\n"),
      dashboardPath,
      metrics: {
        verifiedCount: evaluation.verifiedCount,
        failedCount: evaluation.failedCount,
        settledRuns: evaluation.settledRuns,
        verifiedFixedRate: evaluation.verifiedFixedRate,
        safetyFloorRate: evaluation.safetyFloorRate,
        lookbackWindowDays: evaluation.lookbackWindowDays,
        consecutiveRecentFailures: evaluation.consecutiveRecentFailures,
      },
    };
  }

  /*
   * Builds a structured promotion-readiness recommendation for an
   * approval-gated rule with strong sustained performance.
   */
  public static buildPromotionRecommendationSummary(input: {
    evaluation: RulePromotionEvaluation;
    now: Date;
  }): AdaptiveAutonomyPromotionRecommendation {
    const { evaluation } = input;
    const safeRuleName: string = sanitizeLabel(
      evaluation.ruleName,
      "AI Remediation Rule",
    );
    const approvalRate: number = evaluation.approvalRate ?? 0;
    const verifiedFixedRate: number = evaluation.verifiedFixedRate ?? 0;
    const approvalLabel: string = formatPercent(approvalRate);
    const verifiedLabel: string = formatPercent(verifiedFixedRate);

    const summaryText: string =
      `Rule "${safeRuleName}" is eligible for promotion from ${evaluation.currentMode} to ${evaluation.recommendedMode}: ` +
      `${approvalLabel} human approval (${evaluation.approvedCount}/${evaluation.decidedCount}) and ` +
      `${verifiedLabel} verified-fixed (${evaluation.verifiedCount}/${evaluation.settledRuns}) over the last ${evaluation.lookbackWindowDays}\u00A0days ` +
      `with ${evaluation.recentVerifiedStreak} consecutive recent verified recoveries.`;

    const auditMarkdown: string = [
      `**Adaptive Autonomy Policy: Promotion Readiness Recommendation**`,
      "",
      `- **Rule:** ${safeRuleName} (\`${evaluation.ruleId}\`)`,
      `- **Recommended transition:** \`${evaluation.currentMode}\` -> \`${evaluation.recommendedMode}\``,
      `- **Human approval rate (${evaluation.lookbackWindowDays}d):** ${approvalLabel} (${evaluation.approvedCount}/${evaluation.decidedCount})`,
      `- **Verified-fixed rate (${evaluation.lookbackWindowDays}d):** ${verifiedLabel} (${evaluation.verifiedCount}/${evaluation.settledRuns})`,
      `- **Recent verified streak:** ${evaluation.recentVerifiedStreak} consecutive recoveries (0 recent regressions)`,
    ].join("\n");

    return {
      ruleId: evaluation.ruleId,
      ruleName: safeRuleName,
      projectId: evaluation.projectId,
      currentMode: evaluation.currentMode,
      recommendedMode: evaluation.recommendedMode,
      approvalRate,
      verifiedFixedRate,
      decidedCount: evaluation.decidedCount,
      settledRuns: evaluation.settledRuns,
      recentVerifiedStreak: evaluation.recentVerifiedStreak,
      confidenceScore: evaluation.confidenceScore,
      summaryText,
      auditMarkdown,
      evaluatedAt: input.now.toISOString(),
    };
  }

  /*
   * Builds a concise audit note summarizing a detector noise-tuning adjustment.
   */
  public static buildDetectorTuningAuditNote(
    evaluation: DetectorNoiseTuningEvaluation,
  ): string {
    const dismissLabel: string = formatPercent(evaluation.dismissRate);

    return (
      `Adaptive Autonomy detector tuning for ${evaluation.insightType} (project ${evaluation.projectId}): ` +
      `action=${evaluation.action}, multiplier=${evaluation.previousSensitivityMultiplier.toFixed(2)}x->${evaluation.sensitivityMultiplier.toFixed(2)}x, ` +
      `suppressed=${evaluation.suppressed}, dismissRate=${dismissLabel} (${evaluation.dismissedCount}/${evaluation.totalVerdicts} over ${evaluation.lookbackWindowDays}d), ` +
      `suppressedFingerprints=${evaluation.suppressedFingerprints.length}.`
    );
  }
}

/*
 * Alias export matching the issue's AdaptiveAutonomyController / Policy naming.
 */
export { AdaptiveAutonomyPolicy as AdaptiveAutonomyController };
