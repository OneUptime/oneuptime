import Monitor from "../../../Models/DatabaseModels/Monitor";
import ServiceLevelObjective from "../../../Models/DatabaseModels/ServiceLevelObjective";
import ServiceLevelObjectiveBurnRateRule from "../../../Models/DatabaseModels/ServiceLevelObjectiveBurnRateRule";
import ServiceLevelObjectiveErrorBudgetPolicyTier from "../../../Models/DatabaseModels/ServiceLevelObjectiveErrorBudgetPolicyTier";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import {
  ProductionReviewPullRequestClassification,
  ProductionReviewSloFreezeCheckEnforcement,
} from "../../../Types/CodeRepository/ProductionReview";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import {
  PolicyActionCategory,
  PolicyDecisionEffect,
  PolicyErrorBudgetFreezeStatus,
  PolicyErrorBudgetTighteningMode,
  PolicyEvaluationRequest,
} from "../../../Types/Policy/PolicyGateway";
import SloStatus from "../../../Types/ServiceLevelObjective/SloStatus";
import {
  canSloFireBurnRateRules,
  isBurnRateRuleFiring,
} from "../../../Utils/Slo/SloBurnRateRuleState";
import {
  areSloDeploymentsAllowedInTier,
  computeSloPolicyTier,
  isSameSloPolicyTier,
  isSloStoredDeploymentGateAllowed,
  readSloDeploymentsFrozenAt,
  readSloPolicyTierThreshold,
} from "../../../Utils/Slo/SloErrorBudgetPolicy";
import PostgresAppInstance from "../../Infrastructure/PostgresDatabase";
import MonitorService from "../../Services/MonitorService";
import ServiceLevelObjectiveBurnRateRuleService from "../../Services/ServiceLevelObjectiveBurnRateRuleService";
import ServiceLevelObjectiveErrorBudgetPolicyTierService from "../../Services/ServiceLevelObjectiveErrorBudgetPolicyTierService";
import ServiceLevelObjectiveService from "../../Services/ServiceLevelObjectiveService";
import QueryHelper from "../../Types/Database/QueryHelper";
import ProductionReviewScope, {
  ProductionReviewScopeResult,
} from "../CodeRepository/ProductionReview/ProductionReviewScope";
import logger from "../Logger";
import CaptureSpan from "../Telemetry/CaptureSpan";

/*
 * SLO ERROR BUDGET POLICY CHECK (P4.6).
 *
 * Bridges live SLO error-budget state (ServiceLevelObjective.deploymentsAllowed,
 * ServiceLevelObjectiveErrorBudgetPolicyTier, and active burn-rate rules) into:
 *   1. The unified G1 PolicyGatewayService (default error-budget freeze hook):
 *      - Hard freeze (`deploymentsAllowed === false`) => Deny non-fix changes
 *      - Critical burn-rate spike (>= 14.4x or firing critical burn rule) =>
 *        RequireTwoPersonApproval for non-fix changes
 *      - Elevated burn-rate spike (>= 6x, firing burn rule, AtRisk burning >= 2x,
 *        or tight <= 25% policy tier) => RequireApproval for non-fix changes
 *      - Reliability fixes, security fixes, reverts, hotfixes, and auto-remediation
 *        actions are exempted so teams can always ship fixes that restore the SLO.
 *   2. ProductionReviewFindings / ProductionReviewRunner:
 *      - Flags non-fix feature pull requests against frozen SLOs
 *      - Explicitly exempts reliability / fix / revert / OneUptime AI fix PRs
 *      - Supports opt-in GitHub check-run escalation (`action_required` / `failure`)
 *        while keeping the default check behavior non-breaking.
 *
 * Pure classification and evaluation functions are exported separately from the
 * tenant-scoped Postgres readers for clean, deterministic unit testing.
 */

// Standard Google SRE multi-window burn-rate tightening thresholds.
export const SLO_ELEVATED_BURN_RATE_THRESHOLD: number = 2;
export const SLO_HIGH_BURN_RATE_THRESHOLD: number = 6;
export const SLO_CRITICAL_BURN_RATE_THRESHOLD: number = 14.4;
export const SLO_CAUTION_TIER_TIGHTENING_THRESHOLD_PERCENTAGE: number = 25;

export const SLO_BUDGET_CHECK_LIMITS: {
  maxServices: number;
  maxMonitors: number;
  maxSlos: number;
  maxTiers: number;
  maxBurnRateRules: number;
  maxTitleLength: number;
  maxBodyScanLength: number;
  maxLabelCount: number;
} = {
  maxServices: 50,
  maxMonitors: 200,
  maxSlos: 100,
  maxTiers: 500,
  maxBurnRateRules: 500,
  maxTitleLength: 500,
  maxBodyScanLength: 10_000,
  maxLabelCount: 100,
};

export interface PullRequestClassificationInput {
  title?: string | null | undefined;
  branchName?: string | null | undefined;
  labels?: ReadonlyArray<string> | null | undefined;
  body?: string | null | undefined;
  category?: PolicyActionCategory | undefined;
  isReliabilityFix?: boolean | undefined;
}

export interface PullRequestClassificationResult {
  isReliabilityOrFix: boolean;
  classification: ProductionReviewPullRequestClassification;
  reason?: string | undefined;
  matchedSignal?: string | undefined;
}

export interface SloFreezeCheckEnforcementInput {
  repositoryLabels?: ReadonlyArray<string> | null | undefined;
  pullRequestLabels?: ReadonlyArray<string> | null | undefined;
  pullRequestBody?: string | null | undefined;
  taskContextEnforcement?: boolean | "action_required" | "failure" | undefined;
}

export interface SloErrorBudgetInput {
  id?: ObjectID | string | null | undefined;
  _id?: string | null | undefined;
  name?: string | null | undefined;
  isEnabled?: boolean | null | undefined;
  isArchived?: boolean | null | undefined;
  sloStatus?: SloStatus | string | null | undefined;
  deploymentsAllowed?: boolean | null | undefined;
  deploymentsFrozenAt?: Date | string | null | undefined;
  currentErrorBudgetPolicyTierId?: ObjectID | string | null | undefined;
  currentErrorBudgetPolicyTierName?: string | null | undefined;
  errorBudgetRemainingPercentage?: number | string | null | undefined;
  currentBurnRate?: number | string | null | undefined;
  serviceIds?: ReadonlyArray<ObjectID | string> | null | undefined;
  services?:
    | ReadonlyArray<{
        id?: ObjectID | string | null | undefined;
        _id?: string | null | undefined;
        name?: string | null | undefined;
      }>
    | null
    | undefined;
}

export interface SloPolicyTierInput {
  id?: ObjectID | string | null | undefined;
  _id?: string | null | undefined;
  serviceLevelObjectiveId?: ObjectID | string | null | undefined;
  name?: string | null | undefined;
  thresholdPercentage?: number | string | null | undefined;
  whatWeDo?: string | null | undefined;
  freezesDeployments?: boolean | null | undefined;
  isEnabled?: boolean | null | undefined;
}

export interface SloBurnRateInput {
  id?: ObjectID | string | null | undefined;
  _id?: string | null | undefined;
  serviceLevelObjectiveId?: ObjectID | string | null | undefined;
  name?: string | null | undefined;
  isEnabled?: boolean | null | undefined;
  burnRateThreshold?: number | string | null | undefined;
  currentBurnRate?: number | string | null | undefined;
  longWindowInMinutes?: number | null | undefined;
  shortWindowInMinutes?: number | null | undefined;
  shouldCreateIncident?: boolean | null | undefined;
  isFiring?: boolean | null | undefined;
  lastAlertCreatedAt?: Date | string | null | undefined;
  lastAlertResolvedAt?: Date | string | null | undefined;
  lastIncidentCreatedAt?: Date | string | null | undefined;
  lastIncidentResolvedAt?: Date | string | null | undefined;
}

export interface EvaluateSloErrorBudgetOptions {
  elevatedBurnRateThreshold?: number | undefined;
  highBurnRateThreshold?: number | undefined;
  criticalBurnRateThreshold?: number | undefined;
  cautionTierThresholdPercentage?: number | undefined;
}

export interface EvaluatedSloSummary {
  sloId: string;
  sloName: string;
  serviceIds: Array<string>;
  deploymentsAllowed: boolean;
  isFrozen: boolean;
  isBurnRateElevated: boolean;
  isBurnRateCritical: boolean;
  hasFiringBurnRateRule: boolean;
  policyTierId: string | null;
  policyTierName: string | null;
  policyTierThresholdPercentage: number | null;
  policyTierWhatWeDo: string | null;
  errorBudgetRemainingPercentage: number | null;
  currentBurnRate: number | null;
  sloStatus: string | null;
  frozenAt: string | null;
}

export interface SloErrorBudgetEvaluation {
  hasConfiguredSlos: boolean;
  evaluatedSloCount: number;
  deploymentsAllowed: boolean;
  isFrozen: boolean;
  isBurnRateElevated: boolean;
  isBurnRateCritical: boolean;
  activePolicyTierName: string | null;
  activePolicyTierWhatWeDo: string | null;
  highestBurnRate: number | null;
  tighteningMode: PolicyErrorBudgetTighteningMode;
  recommendedEffect: PolicyDecisionEffect;
  frozenSlos: Array<EvaluatedSloSummary>;
  burningSlos: Array<EvaluatedSloSummary>;
  evaluatedSlos: Array<EvaluatedSloSummary>;
  policyErrorBudgetFreeze: PolicyErrorBudgetFreezeStatus | undefined;
}

export interface SloErrorBudgetCheckResult extends SloErrorBudgetEvaluation {
  checkedServiceIds: Array<string>;
  skippedBecauseDisconnected?: boolean | undefined;
  checkError?: string | undefined;
}

export interface SloBudgetCheckQueryOptions {
  skipConnectionCheck?: boolean | undefined;
  evaluationOptions?: EvaluateSloErrorBudgetOptions | undefined;
}

const REVERT_LABELS: ReadonlySet<string> = new Set<string>([
  "revert",
  "rollback",
]);

const SECURITY_LABELS: ReadonlySet<string> = new Set<string>([
  "security",
  "security-fix",
  "secfix",
  "cve",
  "vulnerability",
]);

const RELIABILITY_FIX_LABELS: ReadonlySet<string> = new Set<string>([
  "fix",
  "bug",
  "bugfix",
  "bug-fix",
  "hotfix",
  "hot-fix",
  "reliability",
  "reliability-fix",
  "slo",
  "slo-fix",
  "error-budget",
  "incident",
  "incident-fix",
  "exception",
  "exception-fix",
  "outage",
  "sev0",
  "sev1",
  "sev-0",
  "sev-1",
  "p0",
  "p1",
  "emergency",
  "urgent-fix",
  "oneuptime-fix",
  "deploy-freeze-exempt",
  "freeze-exempt",
]);

const REVERT_BRANCH_PREFIXES: ReadonlyArray<string> = [
  "revert/",
  "revert-",
  "revert_",
  "rollback/",
  "rollback-",
  "rollback_",
  "oneuptime-revert-",
  "oneuptime-revert/",
  "oneuptime/revert-",
  "oneuptime/revert/",
  "oneuptime-ai/revert-",
  "oneuptime-ai/revert/",
];

const SECURITY_BRANCH_PREFIXES: ReadonlyArray<string> = [
  "security/",
  "security-",
  "secfix/",
  "secfix-",
  "oneuptime-security-",
  "oneuptime-security/",
  "oneuptime-ai/security-",
  "oneuptime-ai/security/",
];

const RELIABILITY_BRANCH_PREFIXES: ReadonlyArray<string> = [
  "oneuptime/",
  "oneuptime-fix-",
  "oneuptime-fix/",
  "oneuptime-hotfix-",
  "oneuptime-hotfix/",
  "oneuptime-incident-",
  "oneuptime-incident/",
  "oneuptime-exception-",
  "oneuptime-exception/",
  "oneuptime-reliability-",
  "oneuptime-reliability/",
  "oneuptime-remediation-",
  "oneuptime-remediation/",
  "oneuptime-slo-",
  "oneuptime-slo/",
  "oneuptime-ai/fix-",
  "oneuptime-ai/fix/",
  "oneuptime-ai/hotfix-",
  "oneuptime-ai/hotfix/",
  "oneuptime-ai/incident-",
  "oneuptime-ai/incident/",
  "oneuptime-ai/exception-",
  "oneuptime-ai/exception/",
  "oneuptime-ai/reliability-",
  "oneuptime-ai/reliability/",
  "fix/",
  "fix-",
  "fix_",
  "bugfix/",
  "bugfix-",
  "bugfix_",
  "hotfix/",
  "hotfix-",
  "hotfix_",
  "reliability/",
  "reliability-",
  "incident/",
  "incident-",
  "exception/",
  "exception-",
  "outage/",
  "outage-",
  "slo-fix/",
  "slo-fix-",
  "slo/",
];

const REVERT_TITLE_PREFIXES: ReadonlyArray<string> = [
  'revert "',
  "revert '",
  "revert:",
  "revert(",
  "revert ",
  "[revert]",
  "rollback:",
  "rollback(",
  "rollback ",
  "[rollback]",
];

const SECURITY_TITLE_PREFIXES: ReadonlyArray<string> = [
  "security:",
  "security(",
  "security!:",
  "sec:",
  "sec(",
  "[security]",
];

const RELIABILITY_TITLE_PREFIXES: ReadonlyArray<string> = [
  "fix:",
  "fix(",
  "fix!:",
  "fix ",
  "hotfix:",
  "hotfix(",
  "hotfix!:",
  "hotfix ",
  "bugfix:",
  "bugfix(",
  "bugfix ",
  "reliability:",
  "reliability(",
  "reliability ",
  "incident:",
  "incident(",
  "exception:",
  "exception(",
  "slo:",
  "slo(",
  "[fix]",
  "[hotfix]",
  "[bugfix]",
  "[reliability]",
  "[incident]",
  "[exception]",
  "[outage]",
  "[sev0]",
  "[sev1]",
  "[p0]",
  "[p1]",
];

const RELIABILITY_TITLE_PHRASES: ReadonlyArray<string> = [
  "incident fix",
  "fix incident",
  "exception fix",
  "fix exception",
  "crash fix",
  "outage fix",
  "reliability fix",
  "reliability improvement",
  "error budget",
  "slo fix",
  "security fix",
];

const ENFORCE_FREEZE_FAILURE_LABELS: ReadonlySet<string> = new Set<string>([
  "enforce-slo-freeze:failure",
  "oneuptime:enforce-slo-freeze:failure",
  "slo-deploy-freeze:failure",
  "slo-freeze-enforce:failure",
  "enforce-slo-freeze-failure",
  "slo-deploy-freeze-failure",
]);

const ENFORCE_FREEZE_ACTION_REQUIRED_LABELS: ReadonlySet<string> =
  new Set<string>([
    "enforce-slo-freeze",
    "enforce-slo-freeze:action_required",
    "oneuptime:enforce-slo-freeze",
    "oneuptime:enforce-slo-freeze:action_required",
    "slo-deploy-freeze",
    "slo-deploy-freeze:action_required",
    "slo-freeze-enforce",
    "require-slo-budget",
  ]);

function normalizeId(
  value: ObjectID | string | null | undefined,
): string | null {
  if (!value) {
    return null;
  }

  const trimmed: string = value.toString().trim().toLowerCase();

  return trimmed || null;
}

function readFiniteNumber(value: unknown): number | null {
  if (typeof value === "number") {
    return Number.isFinite(value) ? value : null;
  }

  if (typeof value === "string" && value.trim() !== "") {
    const parsed: number = Number(value.trim());

    return Number.isFinite(parsed) ? parsed : null;
  }

  return null;
}

function readDate(value: Date | string | null | undefined): Date | null {
  if (!value) {
    return null;
  }

  const date: Date = value instanceof Date ? value : new Date(value);

  return Number.isFinite(date.getTime()) ? date : null;
}

function isWordBoundaryChar(ch: string | undefined): boolean {
  if (!ch) {
    return true;
  }

  const code: number = ch.charCodeAt(0);
  const isLower: boolean = code >= 97 && code <= 122;
  const isUpper: boolean = code >= 65 && code <= 90;
  const isDigit: boolean = code >= 48 && code <= 57;

  return !(isLower || isUpper || isDigit || ch === "_");
}

function containsWholeWord(haystack: string, word: string): boolean {
  if (!haystack || !word) {
    return false;
  }

  let from: number = 0;

  while (from <= haystack.length - word.length) {
    const index: number = haystack.indexOf(word, from);

    if (index === -1) {
      return false;
    }

    const before: string | undefined =
      index > 0 ? haystack.charAt(index - 1) : undefined;
    const after: string | undefined = haystack.charAt(index + word.length);

    if (isWordBoundaryChar(before) && isWordBoundaryChar(after)) {
      return true;
    }

    from = index + 1;
  }

  return false;
}

function splitLabelTokens(normalizedLabel: string): Array<string> {
  const tokens: Array<string> = [];
  let current: string = "";

  for (let i: number = 0; i < normalizedLabel.length; i++) {
    const ch: string = normalizedLabel.charAt(i);
    if (ch === ":" || ch === "/" || ch === " " || ch === "\t") {
      if (current) {
        tokens.push(current);
        current = "";
      }
    } else {
      current += ch;
    }
  }

  if (current) {
    tokens.push(current);
  }

  return tokens;
}

function hasFeatureConventionalPrefix(normalizedTitle: string): boolean {
  return (
    normalizedTitle.startsWith("feat:") ||
    normalizedTitle.startsWith("feat(") ||
    normalizedTitle.startsWith("feat!:") ||
    normalizedTitle.startsWith("feature:") ||
    normalizedTitle.startsWith("feature(")
  );
}

/*
 * Pure pull-request classifier: distinguishes reliability fixes, hotfixes,
 * security fixes, reverts, and OneUptime AI fix branches from standard
 * feature changes so deploy freezes block risky features while letting
 * remediation and reliability work ship.
 */
export function classifyPullRequest(
  input: PullRequestClassificationInput,
): PullRequestClassificationResult {
  if (input.isReliabilityFix === true) {
    return {
      isReliabilityOrFix: true,
      classification: "reliability_fix",
      reason: "explicitly marked as a reliability fix",
      matchedSignal: "isReliabilityFix",
    };
  }

  if (input.category === PolicyActionCategory.ReliabilityFix) {
    return {
      isReliabilityOrFix: true,
      classification: "reliability_fix",
      reason: "categorized as a reliability fix",
      matchedSignal: "category:ReliabilityFix",
    };
  }

  if (input.category === PolicyActionCategory.SecurityFix) {
    return {
      isReliabilityOrFix: true,
      classification: "security_fix",
      reason: "categorized as a security fix",
      matchedSignal: "category:SecurityFix",
    };
  }

  // 1. Labels (highest signal after explicit flags).
  if (Array.isArray(input.labels)) {
    const cappedLabels: ReadonlyArray<string> = input.labels.slice(
      0,
      SLO_BUDGET_CHECK_LIMITS.maxLabelCount,
    );

    for (const rawLabel of cappedLabels) {
      if (typeof rawLabel !== "string") {
        continue;
      }

      const normalized: string = rawLabel.trim().toLowerCase();
      if (!normalized) {
        continue;
      }

      if (REVERT_LABELS.has(normalized)) {
        return {
          isReliabilityOrFix: true,
          classification: "revert",
          reason: `labeled "${rawLabel.trim()}"`,
          matchedSignal: `label:${normalized}`,
        };
      }

      if (SECURITY_LABELS.has(normalized)) {
        return {
          isReliabilityOrFix: true,
          classification: "security_fix",
          reason: `labeled "${rawLabel.trim()}"`,
          matchedSignal: `label:${normalized}`,
        };
      }

      if (RELIABILITY_FIX_LABELS.has(normalized)) {
        return {
          isReliabilityOrFix: true,
          classification: "reliability_fix",
          reason: `labeled "${rawLabel.trim()}"`,
          matchedSignal: `label:${normalized}`,
        };
      }

      const tokens: Array<string> = splitLabelTokens(normalized);
      for (const token of tokens) {
        if (REVERT_LABELS.has(token)) {
          return {
            isReliabilityOrFix: true,
            classification: "revert",
            reason: `labeled "${rawLabel.trim()}"`,
            matchedSignal: `label:${normalized}`,
          };
        }

        if (SECURITY_LABELS.has(token)) {
          return {
            isReliabilityOrFix: true,
            classification: "security_fix",
            reason: `labeled "${rawLabel.trim()}"`,
            matchedSignal: `label:${normalized}`,
          };
        }

        if (RELIABILITY_FIX_LABELS.has(token)) {
          return {
            isReliabilityOrFix: true,
            classification: "reliability_fix",
            reason: `labeled "${rawLabel.trim()}"`,
            matchedSignal: `label:${normalized}`,
          };
        }
      }
    }
  }

  // 2. Branch name (OneUptime AI fix/revert branches and conventional prefixes).
  const rawBranch: string =
    typeof input.branchName === "string"
      ? input.branchName.trim().slice(0, SLO_BUDGET_CHECK_LIMITS.maxTitleLength)
      : "";
  const normalizedBranch: string = rawBranch.toLowerCase();

  if (normalizedBranch) {
    for (const prefix of REVERT_BRANCH_PREFIXES) {
      if (
        normalizedBranch.startsWith(prefix) ||
        normalizedBranch === "revert" ||
        normalizedBranch === "rollback" ||
        normalizedBranch === "oneuptime-revert"
      ) {
        return {
          isReliabilityOrFix: true,
          classification: "revert",
          reason: `branch "${rawBranch}" is a revert/rollback branch`,
          matchedSignal: `branch:${prefix}`,
        };
      }
    }

    for (const prefix of SECURITY_BRANCH_PREFIXES) {
      if (normalizedBranch.startsWith(prefix)) {
        return {
          isReliabilityOrFix: true,
          classification: "security_fix",
          reason: `branch "${rawBranch}" is a security fix branch`,
          matchedSignal: `branch:${prefix}`,
        };
      }
    }

    for (const prefix of RELIABILITY_BRANCH_PREFIXES) {
      if (
        normalizedBranch.startsWith(prefix) ||
        normalizedBranch === "fix" ||
        normalizedBranch === "hotfix" ||
        normalizedBranch === "bugfix"
      ) {
        return {
          isReliabilityOrFix: true,
          classification: "reliability_fix",
          reason:
            prefix === "oneuptime/"
              ? `branch "${rawBranch}" is a OneUptime AI fix branch`
              : `branch "${rawBranch}" is a reliability/fix branch`,
          matchedSignal: `branch:${prefix}`,
        };
      }
    }
  }

  // 3. Pull request title.
  const rawTitle: string =
    typeof input.title === "string"
      ? input.title.trim().slice(0, SLO_BUDGET_CHECK_LIMITS.maxTitleLength)
      : "";
  const normalizedTitle: string = rawTitle.toLowerCase();

  if (normalizedTitle) {
    for (const prefix of REVERT_TITLE_PREFIXES) {
      if (normalizedTitle.startsWith(prefix)) {
        return {
          isReliabilityOrFix: true,
          classification: "revert",
          reason: "pull request title indicates a revert/rollback",
          matchedSignal: `title:${prefix.trim()}`,
        };
      }
    }

    for (const prefix of SECURITY_TITLE_PREFIXES) {
      if (normalizedTitle.startsWith(prefix)) {
        return {
          isReliabilityOrFix: true,
          classification: "security_fix",
          reason: "pull request title indicates a security fix",
          matchedSignal: `title:${prefix.trim()}`,
        };
      }
    }

    for (const prefix of RELIABILITY_TITLE_PREFIXES) {
      if (normalizedTitle.startsWith(prefix)) {
        return {
          isReliabilityOrFix: true,
          classification: "reliability_fix",
          reason: "pull request title indicates a reliability or bug fix",
          matchedSignal: `title:${prefix.trim()}`,
        };
      }
    }

    // Do not treat explicit `feat:` / `feat(...):` PRs as fixes based on body keywords.
    if (!hasFeatureConventionalPrefix(normalizedTitle)) {
      if (
        containsWholeWord(normalizedTitle, "hotfix") ||
        containsWholeWord(normalizedTitle, "reliability") ||
        containsWholeWord(normalizedTitle, "rollback")
      ) {
        const matchedWord: string = containsWholeWord(normalizedTitle, "hotfix")
          ? "hotfix"
          : containsWholeWord(normalizedTitle, "rollback")
            ? "rollback"
            : "reliability";
        return {
          isReliabilityOrFix: true,
          classification:
            matchedWord === "rollback" ? "revert" : "reliability_fix",
          reason: `pull request title indicates ${matchedWord} work`,
          matchedSignal: `title:${matchedWord}`,
        };
      }

      if (normalizedTitle.includes("cve-")) {
        return {
          isReliabilityOrFix: true,
          classification: "security_fix",
          reason: "pull request title references a CVE security fix",
          matchedSignal: "title:cve",
        };
      }

      for (const phrase of RELIABILITY_TITLE_PHRASES) {
        if (normalizedTitle.includes(phrase)) {
          return {
            isReliabilityOrFix: true,
            classification:
              phrase === "security fix" ? "security_fix" : "reliability_fix",
            reason: `pull request title indicates "${phrase}"`,
            matchedSignal: `title:${phrase}`,
          };
        }
      }
    }
  }

  // 4. Optional explicit body directive (`oneuptime:deploy-freeze-exempt`).
  const bodySnippet: string =
    typeof input.body === "string"
      ? input.body
          .slice(0, SLO_BUDGET_CHECK_LIMITS.maxBodyScanLength)
          .toLowerCase()
      : "";

  if (bodySnippet.includes("oneuptime:deploy-freeze-exempt")) {
    return {
      isReliabilityOrFix: true,
      classification: "reliability_fix",
      reason: "explicitly marked exempt via oneuptime:deploy-freeze-exempt",
      matchedSignal: "body:oneuptime:deploy-freeze-exempt",
    };
  }

  return {
    isReliabilityOrFix: false,
    classification: "feature_or_standard",
  };
}

/*
 * Convenience predicate for callers that only need the yes/no answer.
 */
export function isReliabilityOrFixPullRequest(
  input: PullRequestClassificationInput,
): boolean {
  return classifyPullRequest(input).isReliabilityOrFix;
}

/*
 * Resolves optional opt-in GitHub check-run enforcement mode for active SLO
 * deploy freezes. Defaults to "none" so repositories that have not opted in
 * remain non-breaking (neutral check run + PR comment callout).
 */
export function resolveSloFreezeCheckEnforcement(
  input: SloFreezeCheckEnforcementInput,
): ProductionReviewSloFreezeCheckEnforcement {
  let mode: ProductionReviewSloFreezeCheckEnforcement = "none";

  const upgrade: (
    candidate: ProductionReviewSloFreezeCheckEnforcement,
  ) => void = (candidate: ProductionReviewSloFreezeCheckEnforcement): void => {
    if (candidate === "failure") {
      mode = "failure";
    } else if (candidate === "action_required" && mode === "none") {
      mode = "action_required";
    }
  };

  if (input.taskContextEnforcement === "failure") {
    upgrade("failure");
  } else if (
    input.taskContextEnforcement === "action_required" ||
    input.taskContextEnforcement === true
  ) {
    upgrade("action_required");
  }

  const scanLabels: (
    labels: ReadonlyArray<string> | null | undefined,
  ) => void = (labels: ReadonlyArray<string> | null | undefined): void => {
    if (!Array.isArray(labels)) {
      return;
    }

    for (const rawLabel of labels.slice(
      0,
      SLO_BUDGET_CHECK_LIMITS.maxLabelCount,
    )) {
      if (typeof rawLabel !== "string") {
        continue;
      }

      const normalized: string = rawLabel.trim().toLowerCase();
      if (!normalized) {
        continue;
      }

      if (ENFORCE_FREEZE_FAILURE_LABELS.has(normalized)) {
        upgrade("failure");
      } else if (ENFORCE_FREEZE_ACTION_REQUIRED_LABELS.has(normalized)) {
        upgrade("action_required");
      }
    }
  };

  scanLabels(input.repositoryLabels);
  scanLabels(input.pullRequestLabels);

  if (typeof input.pullRequestBody === "string" && input.pullRequestBody) {
    const bodyLower: string = input.pullRequestBody
      .slice(0, SLO_BUDGET_CHECK_LIMITS.maxBodyScanLength)
      .toLowerCase();

    if (
      bodyLower.includes("oneuptime:enforce-slo-freeze=failure") ||
      bodyLower.includes("oneuptime:enforce-slo-freeze:failure")
    ) {
      upgrade("failure");
    } else if (
      bodyLower.includes("oneuptime:enforce-slo-freeze=action_required") ||
      bodyLower.includes("oneuptime:enforce-slo-freeze:action_required") ||
      bodyLower.includes("oneuptime:enforce-slo-freeze")
    ) {
      upgrade("action_required");
    }
  }

  return mode;
}

function extractSloServiceIds(slo: SloErrorBudgetInput): Array<string> {
  const ids: Array<string> = [];
  const seen: Set<string> = new Set<string>();

  const push: (raw: ObjectID | string | null | undefined) => void = (
    raw: ObjectID | string | null | undefined,
  ): void => {
    const id: string | null = normalizeId(raw);
    if (id && !seen.has(id)) {
      seen.add(id);
      ids.push(id);
    }
  };

  if (Array.isArray(slo.serviceIds)) {
    for (const id of slo.serviceIds) {
      push(id);
    }
  }

  if (Array.isArray(slo.services)) {
    for (const service of slo.services) {
      push(service?.id || service?._id);
    }
  }

  return ids;
}

function isRuleActivelyFiring(
  slo: SloErrorBudgetInput,
  rule: SloBurnRateInput,
): boolean {
  if (rule.isEnabled === false) {
    return false;
  }

  if (
    !canSloFireBurnRateRules({
      isEnabled: slo.isEnabled,
      sloStatus: slo.sloStatus as SloStatus | undefined,
    })
  ) {
    return false;
  }

  if (rule.isFiring === true) {
    return true;
  }

  return isBurnRateRuleFiring({
    lastAlertCreatedAt: readDate(rule.lastAlertCreatedAt),
    lastAlertResolvedAt: readDate(rule.lastAlertResolvedAt),
    lastIncidentCreatedAt: readDate(rule.lastIncidentCreatedAt),
    lastIncidentResolvedAt: readDate(rule.lastIncidentResolvedAt),
  });
}

function formatBurnRate(value: number): string {
  const rounded: number = Math.round(value * 100) / 100;
  return `${String(rounded)}x`;
}

function buildEmptyEvaluation(): SloErrorBudgetEvaluation {
  return {
    hasConfiguredSlos: false,
    evaluatedSloCount: 0,
    deploymentsAllowed: true,
    isFrozen: false,
    isBurnRateElevated: false,
    isBurnRateCritical: false,
    activePolicyTierName: null,
    activePolicyTierWhatWeDo: null,
    highestBurnRate: null,
    tighteningMode: "none",
    recommendedEffect: PolicyDecisionEffect.Allow,
    frozenSlos: [],
    burningSlos: [],
    evaluatedSlos: [],
    policyErrorBudgetFreeze: undefined,
  };
}

function compareSloSeverity(
  a: EvaluatedSloSummary,
  b: EvaluatedSloSummary,
): number {
  if (a.isFrozen !== b.isFrozen) {
    return a.isFrozen ? -1 : 1;
  }

  if (a.isBurnRateCritical !== b.isBurnRateCritical) {
    return a.isBurnRateCritical ? -1 : 1;
  }

  const aBudget: number =
    a.errorBudgetRemainingPercentage !== null
      ? a.errorBudgetRemainingPercentage
      : Number.POSITIVE_INFINITY;
  const bBudget: number =
    b.errorBudgetRemainingPercentage !== null
      ? b.errorBudgetRemainingPercentage
      : Number.POSITIVE_INFINITY;

  if (aBudget !== bBudget) {
    return aBudget - bBudget;
  }

  const aBurn: number = a.currentBurnRate ?? -1;
  const bBurn: number = b.currentBurnRate ?? -1;

  if (aBurn !== bBurn) {
    return bBurn - aBurn;
  }

  return a.sloName.localeCompare(b.sloName);
}

/*
 * Pure evaluation of live SLO error budget state, error-budget policy tiers,
 * and active burn-rate signals. Produces both structured summaries for PR
 * checks and a PolicyErrorBudgetFreezeStatus compatible with PolicyGatewayService.
 */
export function evaluateSloErrorBudgetState(
  slos: ReadonlyArray<SloErrorBudgetInput>,
  tiers: ReadonlyArray<SloPolicyTierInput> = [],
  burnRates: ReadonlyArray<SloBurnRateInput> = [],
  options: EvaluateSloErrorBudgetOptions = {},
): SloErrorBudgetEvaluation {
  const elevatedBurnThreshold: number =
    options.elevatedBurnRateThreshold ?? SLO_ELEVATED_BURN_RATE_THRESHOLD;
  const highBurnThreshold: number =
    options.highBurnRateThreshold ?? SLO_HIGH_BURN_RATE_THRESHOLD;
  const criticalBurnThreshold: number =
    options.criticalBurnRateThreshold ?? SLO_CRITICAL_BURN_RATE_THRESHOLD;
  const cautionTierThreshold: number =
    options.cautionTierThresholdPercentage ??
    SLO_CAUTION_TIER_TIGHTENING_THRESHOLD_PERCENTAGE;

  const activeSlos: Array<SloErrorBudgetInput> = [];
  const seenSloIds: Set<string> = new Set<string>();

  for (const slo of slos) {
    if (!slo || slo.isEnabled === false || slo.isArchived === true) {
      continue;
    }

    const sloId: string | null = normalizeId(slo.id || slo._id);
    if (!sloId || seenSloIds.has(sloId)) {
      continue;
    }

    seenSloIds.add(sloId);
    activeSlos.push(slo);
  }

  if (activeSlos.length === 0) {
    return buildEmptyEvaluation();
  }

  const tiersBySloId: Map<string, Array<SloPolicyTierInput>> = new Map();
  for (const tier of tiers) {
    if (!tier || tier.isEnabled === false) {
      continue;
    }

    const sloId: string | null = normalizeId(tier.serviceLevelObjectiveId);
    if (!sloId) {
      continue;
    }

    const list: Array<SloPolicyTierInput> = tiersBySloId.get(sloId) || [];
    list.push(tier);
    tiersBySloId.set(sloId, list);
  }

  const burnRulesBySloId: Map<string, Array<SloBurnRateInput>> = new Map();
  for (const rule of burnRates) {
    if (!rule || rule.isEnabled === false) {
      continue;
    }

    const sloId: string | null = normalizeId(rule.serviceLevelObjectiveId);
    if (!sloId) {
      continue;
    }

    const list: Array<SloBurnRateInput> = burnRulesBySloId.get(sloId) || [];
    list.push(rule);
    burnRulesBySloId.set(sloId, list);
  }

  const evaluatedSlos: Array<EvaluatedSloSummary> = [];
  let highestBurnRate: number | null = null;
  let anyCriticalBurn: boolean = false;
  let anyElevatedBurn: boolean = false;
  let anyTightCautionTier: boolean = false;

  for (const slo of activeSlos) {
    const sloId: string = normalizeId(slo.id || slo._id)!;
    const sloName: string = (slo.name || "").trim() || sloId;
    const sloTiers: Array<SloPolicyTierInput> = tiersBySloId.get(sloId) || [];
    const sloBurnRules: Array<SloBurnRateInput> =
      burnRulesBySloId.get(sloId) || [];
    const remainingBudget: number | null = readFiniteNumber(
      slo.errorBudgetRemainingPercentage,
    );

    /*
     * Resolve the active policy tier: prefer stored currentErrorBudgetPolicyTierId,
     * else compute from budget remaining via SloErrorBudgetPolicy.computeSloPolicyTier.
     */
    let activeTier: SloPolicyTierInput | null = null;
    if (slo.currentErrorBudgetPolicyTierId && sloTiers.length > 0) {
      activeTier =
        sloTiers.find((tier: SloPolicyTierInput): boolean => {
          return isSameSloPolicyTier(
            tier.id || tier._id,
            slo.currentErrorBudgetPolicyTierId,
          );
        }) || null;
    }

    if (!activeTier && remainingBudget !== null && sloTiers.length > 0) {
      activeTier = computeSloPolicyTier({
        budgetRemainingPercentage: remainingBudget,
        tiers: sloTiers.map((tier: SloPolicyTierInput) => {
          return {
            ...tier,
            id: tier.id || tier._id || undefined,
          };
        }),
        currentTierId: slo.currentErrorBudgetPolicyTierId,
      });
    }

    const storedAllowed: boolean = isSloStoredDeploymentGateAllowed({
      deploymentsAllowed: slo.deploymentsAllowed,
    });
    const tierAllowed: boolean =
      slo.deploymentsAllowed === undefined || slo.deploymentsAllowed === null
        ? areSloDeploymentsAllowedInTier(activeTier)
        : true;
    const deploymentsAllowed: boolean = storedAllowed && tierAllowed;
    const isFrozen: boolean = !deploymentsAllowed;

    // Resolve highest burn rate from the SLO itself and any per-SLO burn-rate inputs.
    let sloBurnRate: number | null = readFiniteNumber(slo.currentBurnRate);
    let hasFiringRule: boolean = false;
    let hasCriticalFiringRule: boolean = false;

    for (const rule of sloBurnRules) {
      const ruleCurrentBurn: number | null = readFiniteNumber(
        rule.currentBurnRate,
      );
      if (
        ruleCurrentBurn !== null &&
        (sloBurnRate === null || ruleCurrentBurn > sloBurnRate)
      ) {
        sloBurnRate = ruleCurrentBurn;
      }

      if (isRuleActivelyFiring(slo, rule)) {
        hasFiringRule = true;
        const ruleThreshold: number | null = readFiniteNumber(
          rule.burnRateThreshold,
        );
        if (
          rule.shouldCreateIncident === true ||
          (ruleThreshold !== null && ruleThreshold >= criticalBurnThreshold)
        ) {
          hasCriticalFiringRule = true;
        }
      }
    }

    if (
      sloBurnRate !== null &&
      (highestBurnRate === null || sloBurnRate > highestBurnRate)
    ) {
      highestBurnRate = sloBurnRate;
    }

    const activeTierThreshold: number | null = activeTier
      ? readSloPolicyTierThreshold(activeTier.thresholdPercentage)
      : null;
    const activeTierName: string | null =
      (activeTier?.name || slo.currentErrorBudgetPolicyTierName || "").trim() ||
      null;
    const activeTierWhatWeDo: string | null =
      (activeTier?.whatWeDo || "").trim() || null;

    const isAtRiskOrExhausted: boolean =
      slo.sloStatus === SloStatus.AtRisk ||
      slo.sloStatus === SloStatus.BudgetExhausted;
    const isExhaustedStatus: boolean =
      slo.sloStatus === SloStatus.BudgetExhausted;

    const isBurnRateCritical: boolean =
      hasCriticalFiringRule ||
      (sloBurnRate !== null && sloBurnRate >= criticalBurnThreshold) ||
      (isExhaustedStatus &&
        sloBurnRate !== null &&
        sloBurnRate >= highBurnThreshold);

    const isBurnRateElevated: boolean =
      isBurnRateCritical ||
      hasFiringRule ||
      (sloBurnRate !== null && sloBurnRate >= highBurnThreshold) ||
      (sloBurnRate !== null &&
        sloBurnRate >= elevatedBurnThreshold &&
        (isAtRiskOrExhausted || activeTierName !== null));

    const isTightCautionTier: boolean =
      !isFrozen &&
      ((activeTierThreshold !== null &&
        activeTierThreshold <= cautionTierThreshold) ||
        isExhaustedStatus);

    if (isBurnRateCritical) {
      anyCriticalBurn = true;
    }
    if (isBurnRateElevated) {
      anyElevatedBurn = true;
    }
    if (isTightCautionTier) {
      anyTightCautionTier = true;
    }

    const frozenDate: Date | null = readSloDeploymentsFrozenAt(
      slo.deploymentsFrozenAt,
    );

    evaluatedSlos.push({
      sloId,
      sloName,
      serviceIds: extractSloServiceIds(slo),
      deploymentsAllowed,
      isFrozen,
      isBurnRateElevated,
      isBurnRateCritical,
      hasFiringBurnRateRule: hasFiringRule,
      policyTierId: normalizeId(
        activeTier?.id || activeTier?._id || slo.currentErrorBudgetPolicyTierId,
      ),
      policyTierName: activeTierName,
      policyTierThresholdPercentage: activeTierThreshold,
      policyTierWhatWeDo: activeTierWhatWeDo,
      errorBudgetRemainingPercentage: remainingBudget,
      currentBurnRate: sloBurnRate,
      sloStatus: slo.sloStatus ? String(slo.sloStatus) : null,
      frozenAt: isFrozen && frozenDate ? frozenDate.toISOString() : null,
    });
  }

  evaluatedSlos.sort(compareSloSeverity);

  const frozenSlos: Array<EvaluatedSloSummary> = evaluatedSlos.filter(
    (entry: EvaluatedSloSummary): boolean => {
      return entry.isFrozen;
    },
  );
  const burningSlos: Array<EvaluatedSloSummary> = evaluatedSlos.filter(
    (entry: EvaluatedSloSummary): boolean => {
      return entry.isBurnRateElevated;
    },
  );

  const deploymentsAllowed: boolean = frozenSlos.length === 0;
  const isFrozen: boolean = !deploymentsAllowed;

  let tighteningMode: PolicyErrorBudgetTighteningMode = "none";
  let recommendedEffect: PolicyDecisionEffect = PolicyDecisionEffect.Allow;

  if (isFrozen) {
    tighteningMode = "frozen";
    recommendedEffect = PolicyDecisionEffect.Deny;
  } else if (anyCriticalBurn) {
    tighteningMode = "critical_burn";
    recommendedEffect = PolicyDecisionEffect.RequireTwoPersonApproval;
  } else if (anyElevatedBurn) {
    tighteningMode = "elevated_burn";
    recommendedEffect = PolicyDecisionEffect.RequireApproval;
  } else if (anyTightCautionTier) {
    tighteningMode = "caution_tier";
    recommendedEffect = PolicyDecisionEffect.RequireApproval;
  }

  const primarySlo: EvaluatedSloSummary | undefined =
    frozenSlos[0] ||
    burningSlos[0] ||
    evaluatedSlos.find((entry: EvaluatedSloSummary): boolean => {
      return entry.policyTierName !== null;
    }) ||
    evaluatedSlos[0];

  const activePolicyTierName: string | null =
    primarySlo?.policyTierName || null;
  const activePolicyTierWhatWeDo: string | null =
    primarySlo?.policyTierWhatWeDo || null;

  let policyErrorBudgetFreeze: PolicyErrorBudgetFreezeStatus | undefined =
    undefined;

  if (tighteningMode !== "none" && primarySlo) {
    let reason: string;

    if (tighteningMode === "frozen") {
      const tierSuffix: string = primarySlo.policyTierName
        ? ` (tier "${primarySlo.policyTierName}")`
        : "";
      const extraCount: number = frozenSlos.length - 1;
      const moreSuffix: string =
        extraCount > 0
          ? ` and ${extraCount} other frozen ${extraCount === 1 ? "SLO" : "SLOs"}`
          : "";
      reason = `Deployments are frozen by SLO error budget policy for "${primarySlo.sloName}"${tierSuffix}${moreSuffix}.`;
    } else if (tighteningMode === "critical_burn") {
      const burnText: string =
        highestBurnRate !== null
          ? ` at ${formatBurnRate(highestBurnRate)}`
          : "";
      reason = `SLO "${primarySlo.sloName}" is experiencing a critical error-budget burn-rate spike${burnText}; two-person approval is required for non-fix changes.`;
    } else if (tighteningMode === "elevated_burn") {
      const burnText: string =
        highestBurnRate !== null
          ? ` (${formatBurnRate(highestBurnRate)} burn rate)`
          : "";
      reason = `SLO "${primarySlo.sloName}" has an elevated error-budget burn rate${burnText}; human approval is required for non-fix changes.`;
    } else {
      const tierText: string = primarySlo.policyTierName
        ? `"${primarySlo.policyTierName}"`
        : "restricted";
      reason = `SLO "${primarySlo.sloName}" is in the ${tierText} error-budget policy tier; human approval is required for non-fix changes.`;
    }

    policyErrorBudgetFreeze = {
      isFrozen: true,
      deploymentsAllowed,
      tighteningMode,
      effect: recommendedEffect,
      exemptReliabilityFixes: true,
      sloId: primarySlo.sloId,
      sloName: primarySlo.sloName,
      ...(primarySlo.serviceIds.length === 1
        ? { serviceId: primarySlo.serviceIds[0]! }
        : {}),
      ...(activePolicyTierName ? { activeTierName: activePolicyTierName } : {}),
      ...(highestBurnRate !== null ? { highestBurnRate } : {}),
      reason,
    };
  }

  return {
    hasConfiguredSlos: true,
    evaluatedSloCount: evaluatedSlos.length,
    deploymentsAllowed,
    isFrozen,
    isBurnRateElevated: anyElevatedBurn,
    isBurnRateCritical: anyCriticalBurn,
    activePolicyTierName,
    activePolicyTierWhatWeDo,
    highestBurnRate,
    tighteningMode,
    recommendedEffect,
    frozenSlos,
    burningSlos,
    evaluatedSlos,
    policyErrorBudgetFreeze,
  };
}

function readStringArrayFromMetadata(
  metadata: JSONObject | undefined,
  key: string,
): Array<string> {
  if (!metadata || !Array.isArray(metadata[key])) {
    return [];
  }

  return (metadata[key] as Array<unknown>)
    .filter((entry: unknown): entry is string => {
      return typeof entry === "string" && entry.trim().length > 0;
    })
    .map((entry: string): string => {
      return entry.trim();
    });
}

function readStringFromMetadata(
  metadata: JSONObject | undefined,
  key: string,
): string | undefined {
  if (!metadata) {
    return undefined;
  }

  const value: unknown = metadata[key];
  if (typeof value === "string" && value.trim().length > 0) {
    return value.trim();
  }

  return undefined;
}

export interface PolicyRequestSloTargets {
  serviceIds: Array<string>;
  codeRepositoryId?: string | undefined;
}

export default class SloBudgetPolicyCheck {
  public static extractPolicyRequestTargets(
    request: PolicyEvaluationRequest | undefined,
  ): PolicyRequestSloTargets {
    const serviceIds: Array<string> = [];
    const seenServices: Set<string> = new Set<string>();

    const pushServiceId: (raw: string | undefined) => void = (
      raw: string | undefined,
    ): void => {
      if (!raw) {
        return;
      }

      const trimmed: string = raw.trim();
      const lower: string = trimmed.toLowerCase();
      if (
        trimmed &&
        ObjectID.isValidUUID(trimmed) &&
        !seenServices.has(lower) &&
        serviceIds.length < SLO_BUDGET_CHECK_LIMITS.maxServices
      ) {
        seenServices.add(lower);
        serviceIds.push(trimmed);
      }
    };

    pushServiceId(request?.target?.serviceId);
    if (Array.isArray(request?.target?.serviceIds)) {
      for (const id of request.target.serviceIds) {
        pushServiceId(id);
      }
    }
    pushServiceId(readStringFromMetadata(request?.metadata, "serviceId"));
    for (const id of readStringArrayFromMetadata(
      request?.metadata,
      "serviceIds",
    )) {
      pushServiceId(id);
    }

    const rawRepoId: string | undefined =
      request?.target?.codeRepositoryId ||
      request?.target?.repositoryId ||
      readStringFromMetadata(request?.metadata, "codeRepositoryId");
    const codeRepositoryId: string | undefined =
      rawRepoId && ObjectID.isValidUUID(rawRepoId.trim())
        ? rawRepoId.trim()
        : undefined;

    return {
      serviceIds,
      ...(codeRepositoryId ? { codeRepositoryId } : {}),
    };
  }

  public static hasPolicyRequestTarget(
    request: PolicyEvaluationRequest | undefined,
  ): boolean {
    const targets: PolicyRequestSloTargets =
      this.extractPolicyRequestTargets(request);

    return targets.serviceIds.length > 0 || Boolean(targets.codeRepositoryId);
  }

  /*
   * Tenant-scoped live SLO error-budget check for a set of service IDs.
   * Reads ServiceLevelObjectives linked directly to the services (and via
   * service-linked Monitors), plus their enabled error-budget policy tiers and
   * burn-rate rules. Fail-safe when Postgres is disconnected or no SLOs exist.
   */
  @CaptureSpan()
  public static async checkForServices(
    projectId: ObjectID | string,
    serviceIds: ReadonlyArray<ObjectID | string>,
    options: SloBudgetCheckQueryOptions = {},
  ): Promise<SloErrorBudgetCheckResult> {
    const projectIdStr: string = projectId?.toString().trim() || "";
    const normalizedServiceIds: Array<string> = [];
    const seen: Set<string> = new Set<string>();

    for (const rawId of serviceIds || []) {
      const idStr: string = rawId?.toString().trim() || "";
      const lower: string = idStr.toLowerCase();
      if (
        idStr &&
        ObjectID.isValidUUID(idStr) &&
        !seen.has(lower) &&
        normalizedServiceIds.length < SLO_BUDGET_CHECK_LIMITS.maxServices
      ) {
        seen.add(lower);
        normalizedServiceIds.push(idStr);
      }
    }

    if (
      !ObjectID.isValidUUID(projectIdStr) ||
      normalizedServiceIds.length === 0
    ) {
      return {
        ...buildEmptyEvaluation(),
        checkedServiceIds: normalizedServiceIds,
      };
    }

    if (!options.skipConnectionCheck && !PostgresAppInstance.isConnected()) {
      return {
        ...buildEmptyEvaluation(),
        checkedServiceIds: normalizedServiceIds,
        skippedBecauseDisconnected: true,
      };
    }

    const projectObjectId: ObjectID = new ObjectID(projectIdStr);
    const serviceObjectIds: Array<ObjectID> = normalizedServiceIds.map(
      (id: string): ObjectID => {
        return new ObjectID(id);
      },
    );

    try {
      const sloSelect: Record<string, unknown> = {
        _id: true,
        name: true,
        isEnabled: true,
        isArchived: true,
        sloStatus: true,
        deploymentsAllowed: true,
        deploymentsFrozenAt: true,
        currentErrorBudgetPolicyTierId: true,
        currentErrorBudgetPolicyTierName: true,
        errorBudgetRemainingPercentage: true,
        currentBurnRate: true,
        services: {
          _id: true,
          name: true,
        },
      };

      const baseQuery: Record<string, unknown> = {
        projectId: projectObjectId,
        isEnabled: true,
        isArchived: false,
      };

      const [directServiceSlos, linkedMonitors]: [
        Array<ServiceLevelObjective>,
        Array<Monitor>,
      ] = await Promise.all([
        ServiceLevelObjectiveService.findBy({
          query: {
            ...baseQuery,
            services: QueryHelper.inRelationArray(serviceObjectIds),
          } as never,
          select: sloSelect as never,
          sort: { name: SortOrder.Ascending },
          limit: SLO_BUDGET_CHECK_LIMITS.maxSlos,
          skip: 0,
          props: { isRoot: true },
        }),
        MonitorService.findBy({
          query: {
            projectId: projectObjectId,
            services: QueryHelper.inRelationArray(serviceObjectIds),
          } as never,
          select: { _id: true },
          limit: SLO_BUDGET_CHECK_LIMITS.maxMonitors,
          skip: 0,
          props: { isRoot: true },
        }).catch((): Array<Monitor> => {
          return [];
        }),
      ]);

      const monitorIds: Array<ObjectID> = linkedMonitors
        .map((monitor: Monitor): ObjectID | null => {
          return monitor.id || null;
        })
        .filter((id: ObjectID | null): id is ObjectID => {
          return id !== null;
        });

      const monitorSlos: Array<ServiceLevelObjective> =
        monitorIds.length > 0
          ? await ServiceLevelObjectiveService.findBy({
              query: {
                ...baseQuery,
                monitors: QueryHelper.inRelationArray(monitorIds),
              } as never,
              select: sloSelect as never,
              sort: { name: SortOrder.Ascending },
              limit: SLO_BUDGET_CHECK_LIMITS.maxSlos,
              skip: 0,
              props: { isRoot: true },
            }).catch((): Array<ServiceLevelObjective> => {
              return [];
            })
          : [];

      const uniqueSlos: Array<ServiceLevelObjective> = [];
      const seenSloIds: Set<string> = new Set<string>();

      for (const slo of [...directServiceSlos, ...monitorSlos]) {
        const sloId: string | null = normalizeId(slo.id || slo._id);
        if (!sloId || seenSloIds.has(sloId)) {
          continue;
        }
        seenSloIds.add(sloId);
        uniqueSlos.push(slo);
        if (uniqueSlos.length >= SLO_BUDGET_CHECK_LIMITS.maxSlos) {
          break;
        }
      }

      if (uniqueSlos.length === 0) {
        return {
          ...buildEmptyEvaluation(),
          checkedServiceIds: normalizedServiceIds,
        };
      }

      const sloObjectIds: Array<ObjectID> = uniqueSlos
        .map((slo: ServiceLevelObjective): ObjectID | null => {
          const idStr: string | null = normalizeId(slo.id || slo._id);
          return idStr && ObjectID.isValidUUID(idStr)
            ? new ObjectID(idStr)
            : null;
        })
        .filter((id: ObjectID | null): id is ObjectID => {
          return id !== null;
        });

      const [tiers, burnRateRules]: [
        Array<ServiceLevelObjectiveErrorBudgetPolicyTier>,
        Array<ServiceLevelObjectiveBurnRateRule>,
      ] =
        sloObjectIds.length > 0
          ? await Promise.all([
              ServiceLevelObjectiveErrorBudgetPolicyTierService.findBy({
                query: {
                  projectId: projectObjectId,
                  serviceLevelObjectiveId: QueryHelper.any(sloObjectIds),
                  isEnabled: true,
                },
                select: {
                  _id: true,
                  serviceLevelObjectiveId: true,
                  name: true,
                  thresholdPercentage: true,
                  whatWeDo: true,
                  freezesDeployments: true,
                  isEnabled: true,
                },
                limit: SLO_BUDGET_CHECK_LIMITS.maxTiers,
                skip: 0,
                props: { isRoot: true },
              }).catch(
                (): Array<ServiceLevelObjectiveErrorBudgetPolicyTier> => {
                  return [];
                },
              ),
              ServiceLevelObjectiveBurnRateRuleService.findBy({
                query: {
                  projectId: projectObjectId,
                  serviceLevelObjectiveId: QueryHelper.any(sloObjectIds),
                  isEnabled: true,
                },
                select: {
                  _id: true,
                  serviceLevelObjectiveId: true,
                  name: true,
                  isEnabled: true,
                  burnRateThreshold: true,
                  longWindowInMinutes: true,
                  shortWindowInMinutes: true,
                  shouldCreateIncident: true,
                  lastAlertCreatedAt: true,
                  lastAlertResolvedAt: true,
                  lastIncidentCreatedAt: true,
                  lastIncidentResolvedAt: true,
                },
                limit: SLO_BUDGET_CHECK_LIMITS.maxBurnRateRules,
                skip: 0,
                props: { isRoot: true },
              }).catch((): Array<ServiceLevelObjectiveBurnRateRule> => {
                return [];
              }),
            ])
          : [[], []];

      const evaluation: SloErrorBudgetEvaluation = evaluateSloErrorBudgetState(
        uniqueSlos,
        tiers,
        burnRateRules,
        options.evaluationOptions,
      );

      return {
        ...evaluation,
        checkedServiceIds: normalizedServiceIds,
      };
    } catch (error) {
      const errorMessage: string =
        error instanceof Error ? error.message : String(error);

      logger.warn(
        `SloBudgetPolicyCheck: could not read SLO error-budget state for project ${projectIdStr}; failing safe: ${errorMessage}`,
      );

      return {
        ...buildEmptyEvaluation(),
        checkedServiceIds: normalizedServiceIds,
        checkError: errorMessage,
      };
    }
  }

  /*
   * Tenant-scoped live SLO error-budget check for a connected CodeRepository.
   * Resolves the services served by the repository via ProductionReviewScope,
   * then evaluates all linked SLOs. Fail-safe when DB is disconnected or the
   * repository serves no services / has no SLOs.
   */
  @CaptureSpan()
  public static async checkForRepository(
    projectId: ObjectID | string,
    codeRepositoryId: ObjectID | string,
    options: SloBudgetCheckQueryOptions = {},
  ): Promise<SloErrorBudgetCheckResult> {
    const projectIdStr: string = projectId?.toString().trim() || "";
    const repoIdStr: string = codeRepositoryId?.toString().trim() || "";

    if (
      !ObjectID.isValidUUID(projectIdStr) ||
      !ObjectID.isValidUUID(repoIdStr)
    ) {
      return {
        ...buildEmptyEvaluation(),
        checkedServiceIds: [],
      };
    }

    if (!options.skipConnectionCheck && !PostgresAppInstance.isConnected()) {
      return {
        ...buildEmptyEvaluation(),
        checkedServiceIds: [],
        skippedBecauseDisconnected: true,
      };
    }

    try {
      const scope: ProductionReviewScopeResult =
        await ProductionReviewScope.get({
          projectId: new ObjectID(projectIdStr),
          codeRepositoryId: new ObjectID(repoIdStr),
        });

      const serviceIds: Array<string> = scope.services.map(
        (service: { id: string }): string => {
          return service.id;
        },
      );

      if (serviceIds.length === 0) {
        return {
          ...buildEmptyEvaluation(),
          checkedServiceIds: [],
        };
      }

      return await this.checkForServices(projectIdStr, serviceIds, options);
    } catch (error) {
      const errorMessage: string =
        error instanceof Error ? error.message : String(error);

      logger.warn(
        `SloBudgetPolicyCheck: could not resolve services for repository ${repoIdStr}; failing safe: ${errorMessage}`,
      );

      return {
        ...buildEmptyEvaluation(),
        checkedServiceIds: [],
        checkError: errorMessage,
      };
    }
  }

  /*
   * Default PolicyErrorBudgetFreezeProvider for PolicyGatewayService (P4.6).
   * Resolves SLO error budget status for the request's linked services and/or
   * repository, and attaches PR/fix exemption metadata when the request is a
   * reliability fix, security fix, hotfix, revert, or OneUptime AI fix branch.
   */
  @CaptureSpan()
  public static async checkForPolicyRequest(data: {
    projectId: string;
    request: PolicyEvaluationRequest;
    options?: SloBudgetCheckQueryOptions | undefined;
  }): Promise<PolicyErrorBudgetFreezeStatus | undefined> {
    const targets: PolicyRequestSloTargets = this.extractPolicyRequestTargets(
      data.request,
    );

    if (targets.serviceIds.length === 0 && !targets.codeRepositoryId) {
      return undefined;
    }

    const result: SloErrorBudgetCheckResult =
      targets.serviceIds.length > 0
        ? await this.checkForServices(
            data.projectId,
            targets.serviceIds,
            data.options,
          )
        : await this.checkForRepository(
            data.projectId,
            targets.codeRepositoryId!,
            data.options,
          );

    if (!result.policyErrorBudgetFreeze) {
      return undefined;
    }

    const prClassification: PullRequestClassificationResult =
      classifyPullRequest({
        isReliabilityFix: data.request.isReliabilityFix,
        category: data.request.category,
        branchName: data.request.target?.branchName,
        title:
          readStringFromMetadata(data.request.metadata, "pullRequestTitle") ||
          readStringFromMetadata(data.request.metadata, "title"),
        labels: [
          ...readStringArrayFromMetadata(
            data.request.metadata,
            "pullRequestLabels",
          ),
          ...readStringArrayFromMetadata(data.request.metadata, "labels"),
        ],
        body: readStringFromMetadata(data.request.metadata, "pullRequestBody"),
      });

    /*
     * Align `serviceId` with the request's scoped targets so PolicyGatewayEvaluator
     * always matches when a frozen SLO spans multiple services.
     */
    const normalizedTargets: Set<string> = new Set<string>(
      targets.serviceIds.map((id: string): string => {
        return id.toLowerCase();
      }),
    );
    const primaryMatchedServiceId: string | undefined =
      result.policyErrorBudgetFreeze.serviceId &&
      (normalizedTargets.size === 0 ||
        normalizedTargets.has(
          result.policyErrorBudgetFreeze.serviceId.toLowerCase(),
        ))
        ? result.policyErrorBudgetFreeze.serviceId
        : undefined;

    const status: PolicyErrorBudgetFreezeStatus = {
      ...result.policyErrorBudgetFreeze,
      ...(primaryMatchedServiceId
        ? { serviceId: primaryMatchedServiceId }
        : { serviceId: undefined }),
      ...(prClassification.isReliabilityOrFix
        ? {
            requestExemptedReason:
              prClassification.reason || prClassification.classification,
          }
        : {}),
    };

    if (!primaryMatchedServiceId) {
      delete status.serviceId;
    }

    return status;
  }
}
