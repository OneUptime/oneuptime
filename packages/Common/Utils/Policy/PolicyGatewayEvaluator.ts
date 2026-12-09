import {
  DEFAULT_CONTROL_PLANE_NAMESPACES,
  DEFAULT_PROTECTED_BRANCH_PATTERNS,
  DEFAULT_PROTECTED_ENVIRONMENT_PATTERNS,
  DEFAULT_PROTECTED_NAMESPACE_PATTERNS,
  DEFAULT_SENSITIVE_PATH_PATTERNS,
  POLICY_DECISION_EFFECT_RANK,
  POLICY_RISK_TIER_RANK,
  PolicyActionCategory,
  PolicyActiveIncident,
  PolicyChangeFreezeWindow,
  PolicyDecisionEffect,
  PolicyDecisionReason,
  PolicyDecisionReasonCode,
  PolicyEvaluationContext,
  PolicyEvaluationDecision,
  PolicyEvaluationRequest,
  PolicyExecutionPlane,
  PolicyRiskTier,
  PolicyRule,
  PolicyRuleScope,
  PolicySafetyConfig,
  PolicySeparationOfDuties,
  PolicyTarget,
} from "../../Types/Policy/PolicyGateway";
import { JSONObject } from "../../Types/JSON";

const MAX_GLOB_PATTERN_LENGTH: number = 512;
const MAX_GLOB_VALUE_LENGTH: number = 2048;
const MAX_PROJECT_ID_LENGTH: number = 128;
const MAX_ACTION_LENGTH: number = 256;
const MAX_RULES_PER_EVALUATION: number = 500;
const MAX_FREEZE_WINDOWS_PER_EVALUATION: number = 200;

const VALID_PLANES: ReadonlySet<string> = new Set<string>(
  Object.values(PolicyExecutionPlane),
);
const VALID_RISK_TIERS: ReadonlySet<string> = new Set<string>(
  Object.values(PolicyRiskTier),
);
const VALID_EFFECTS: ReadonlySet<string> = new Set<string>(
  Object.values(PolicyDecisionEffect),
);
const VALID_CATEGORIES: ReadonlySet<string> = new Set<string>(
  Object.values(PolicyActionCategory),
);

function moreRestrictiveEffect(
  current: PolicyDecisionEffect,
  candidate: PolicyDecisionEffect,
): PolicyDecisionEffect {
  return POLICY_DECISION_EFFECT_RANK[candidate] >
    POLICY_DECISION_EFFECT_RANK[current]
    ? candidate
    : current;
}

function higherRiskTier(
  current: PolicyRiskTier,
  candidate: PolicyRiskTier,
): PolicyRiskTier {
  return POLICY_RISK_TIER_RANK[candidate] > POLICY_RISK_TIER_RANK[current]
    ? candidate
    : current;
}

function collapseWildcards(pattern: string): string {
  let result: string = "";
  let previousWasStar: boolean = false;

  for (let i: number = 0; i < pattern.length; i++) {
    const ch: string = pattern.charAt(i);
    if (ch === "*") {
      if (!previousWasStar) {
        result += ch;
        previousWasStar = true;
      }
    } else {
      result += ch;
      previousWasStar = false;
    }
  }

  return result;
}

/*
 * Linear two-pointer wildcard match (`*` matches zero or more chars; `?`
 * matches any single char). Strictly non-regex so adversarial patterns like
 * "*a*a*a*a*b" against long non-matching inputs never trigger ReDoS.
 */
function twoPointerWildcardMatch(pattern: string, value: string): boolean {
  const collapsed: string = collapseWildcards(pattern);
  let pIndex: number = 0;
  let vIndex: number = 0;
  let lastStarIndex: number = -1;
  let matchAfterStar: number = 0;

  while (vIndex < value.length) {
    if (pIndex < collapsed.length && collapsed.charAt(pIndex) === "*") {
      lastStarIndex = pIndex;
      matchAfterStar = vIndex;
      pIndex++;
      continue;
    }

    if (
      pIndex < collapsed.length &&
      (collapsed.charAt(pIndex) === "?" ||
        collapsed.charAt(pIndex) === value.charAt(vIndex))
    ) {
      pIndex++;
      vIndex++;
      continue;
    }

    if (lastStarIndex >= 0) {
      pIndex = lastStarIndex + 1;
      matchAfterStar++;
      vIndex = matchAfterStar;
      continue;
    }

    return false;
  }

  while (pIndex < collapsed.length && collapsed.charAt(pIndex) === "*") {
    pIndex++;
  }

  return pIndex === collapsed.length;
}

// ReDoS-safe glob matcher supporting `*`, `**`, and `?`.
// Handles zero-directory expansion for leading `**/` and infix `/**/` segments
// (for example, `**/*.tf` matches both `main.tf` and `infra/prod/main.tf`).
export function matchPolicyGlob(
  rawPattern: string,
  rawValue: string,
  caseInsensitive: boolean = true,
): boolean {
  if (typeof rawPattern !== "string" || typeof rawValue !== "string") {
    return false;
  }

  const patternTrimmed: string = rawPattern.trim();
  const valueTrimmed: string = rawValue.trim();

  if (
    !patternTrimmed ||
    !valueTrimmed ||
    patternTrimmed.length > MAX_GLOB_PATTERN_LENGTH ||
    valueTrimmed.length > MAX_GLOB_VALUE_LENGTH
  ) {
    return false;
  }

  const pattern: string = caseInsensitive
    ? patternTrimmed.toLowerCase()
    : patternTrimmed;
  const value: string = caseInsensitive
    ? valueTrimmed.toLowerCase()
    : valueTrimmed;

  if (twoPointerWildcardMatch(pattern, value)) {
    return true;
  }

  // Allow `**/foo` to match `foo` at root (zero leading directories).
  if (pattern.startsWith("**/")) {
    const stripped: string = pattern.slice(3);
    if (stripped && twoPointerWildcardMatch(stripped, value)) {
      return true;
    }
  }

  // Allow `a/**/b` to match `a/b` (zero intermediate directories).
  if (pattern.includes("/**/")) {
    const collapsedSlash: string = pattern.split("/**/").join("/");
    if (twoPointerWildcardMatch(collapsedSlash, value)) {
      return true;
    }
    if (collapsedSlash.startsWith("**/")) {
      const stripped: string = collapsedSlash.slice(3);
      if (stripped && twoPointerWildcardMatch(stripped, value)) {
        return true;
      }
    }
  }

  return false;
}

export function matchAnyPolicyGlob(
  patterns: ReadonlyArray<string>,
  value: string | undefined,
  caseInsensitive: boolean = true,
): boolean {
  if (!value) {
    return false;
  }

  for (const pattern of patterns) {
    if (matchPolicyGlob(pattern, value, caseInsensitive)) {
      return true;
    }
  }

  return false;
}

export interface NormalizedRepoPathResult {
  normalized: string | null;
  error?: string | undefined;
}

export function normalizePolicyFilePath(
  rawPath: unknown,
): NormalizedRepoPathResult {
  if (typeof rawPath !== "string") {
    return { normalized: null, error: "File path must be a string." };
  }

  if (rawPath.includes("\0")) {
    return {
      normalized: null,
      error: "File path contains an illegal null byte.",
    };
  }

  if (rawPath.length > MAX_GLOB_VALUE_LENGTH) {
    return {
      normalized: null,
      error: `File path exceeds the ${MAX_GLOB_VALUE_LENGTH}-character limit.`,
    };
  }

  let normalized: string = rawPath.trim().replace(/\\/g, "/");
  while (normalized.startsWith("./")) {
    normalized = normalized.slice(2);
  }
  while (normalized.startsWith("/")) {
    normalized = normalized.slice(1);
  }
  while (normalized.includes("//")) {
    normalized = normalized.split("//").join("/");
  }

  if (!normalized) {
    return { normalized: null, error: "File path cannot be empty." };
  }

  const segments: Array<string> = normalized.split("/");
  if (
    segments.some((segment: string): boolean => {
      return segment === "..";
    })
  ) {
    return {
      normalized: null,
      error: `File path "${rawPath}" contains disallowed directory traversal.`,
    };
  }

  return { normalized };
}

function isNonEmptyStringArray(
  value: unknown,
  maxItemLength: number,
): value is Array<string> {
  if (!Array.isArray(value)) {
    return false;
  }

  for (const item of value) {
    if (
      typeof item !== "string" ||
      item.trim().length === 0 ||
      item.length > maxItemLength
    ) {
      return false;
    }
  }

  return true;
}

function validateScope(scope: unknown, ruleId: string): string | null {
  if (!scope || typeof scope !== "object" || Array.isArray(scope)) {
    return `Policy rule "${ruleId}" must define a scope object.`;
  }

  const s: PolicyRuleScope = scope as PolicyRuleScope;

  if (s.planes !== undefined) {
    if (
      !Array.isArray(s.planes) ||
      s.planes.some((p: unknown): boolean => {
        return typeof p !== "string" || !VALID_PLANES.has(p);
      })
    ) {
      return `Policy rule "${ruleId}" has an invalid planes scope.`;
    }
  }

  if (s.minRiskTier !== undefined && !VALID_RISK_TIERS.has(s.minRiskTier)) {
    return `Policy rule "${ruleId}" has an invalid minRiskTier "${String(s.minRiskTier)}".`;
  }

  if (s.categories !== undefined) {
    if (
      !Array.isArray(s.categories) ||
      s.categories.some((c: unknown): boolean => {
        return typeof c !== "string" || !VALID_CATEGORIES.has(c);
      })
    ) {
      return `Policy rule "${ruleId}" has an invalid categories scope.`;
    }
  }

  const patternFields: Array<keyof PolicyRuleScope> = [
    "actions",
    "repositories",
    "branches",
    "filePaths",
    "namespaces",
    "environments",
    "resourceTypes",
    "resourceIds",
    "mcpServerNames",
    "mcpToolNames",
  ];

  for (const field of patternFields) {
    const fieldValue: unknown = s[field];
    if (
      fieldValue !== undefined &&
      !isNonEmptyStringArray(fieldValue, MAX_GLOB_PATTERN_LENGTH)
    ) {
      return `Policy rule "${ruleId}" has an invalid ${field} scope.`;
    }
  }

  return null;
}

function validateRule(rule: unknown, index: number): string | null {
  if (!rule || typeof rule !== "object" || Array.isArray(rule)) {
    return `Policy rule at index ${index} must be an object.`;
  }

  const r: PolicyRule = rule as PolicyRule;

  if (typeof r.id !== "string" || r.id.trim().length === 0) {
    return `Policy rule at index ${index} is missing a non-empty id.`;
  }

  if (typeof r.effect !== "string" || !VALID_EFFECTS.has(r.effect)) {
    return `Policy rule "${r.id}" has an invalid effect "${String(r.effect)}".`;
  }

  if (
    r.priority !== undefined &&
    (typeof r.priority !== "number" || !Number.isFinite(r.priority))
  ) {
    return `Policy rule "${r.id}" has a non-finite priority.`;
  }

  return validateScope(r.scope, r.id);
}

function validateChangeFreezeWindow(
  window: unknown,
  index: number,
): string | null {
  if (!window || typeof window !== "object" || Array.isArray(window)) {
    return `Change-freeze window at index ${index} must be an object.`;
  }

  const w: PolicyChangeFreezeWindow = window as PolicyChangeFreezeWindow;

  if (typeof w.id !== "string" || w.id.trim().length === 0) {
    return `Change-freeze window at index ${index} is missing a non-empty id.`;
  }

  if (typeof w.name !== "string" || w.name.trim().length === 0) {
    return `Change-freeze window "${w.id}" is missing a non-empty name.`;
  }

  const startMs: number =
    typeof w.startsAt === "string" ? Date.parse(w.startsAt) : Number.NaN;
  const endMs: number =
    typeof w.endsAt === "string" ? Date.parse(w.endsAt) : Number.NaN;

  if (!Number.isFinite(startMs) || !Number.isFinite(endMs) || endMs < startMs) {
    return `Change-freeze window "${w.id}" has an invalid time range.`;
  }

  if (w.effect !== undefined && !VALID_EFFECTS.has(w.effect)) {
    return `Change-freeze window "${w.id}" has an invalid effect "${String(w.effect)}".`;
  }

  if (
    w.planes !== undefined &&
    (!Array.isArray(w.planes) ||
      w.planes.some((p: unknown): boolean => {
        return typeof p !== "string" || !VALID_PLANES.has(p);
      }))
  ) {
    return `Change-freeze window "${w.id}" has invalid planes.`;
  }

  return null;
}

function buildFailClosedDecision(data: {
  code: PolicyDecisionReasonCode;
  message: string;
  evaluatedAt: string;
  matchedRuleIds?: Array<string> | undefined;
  requesterUserId?: string | undefined;
  approvedByUserIds?: Array<string> | undefined;
}): PolicyEvaluationDecision {
  return {
    effect: PolicyDecisionEffect.Deny,
    allowed: false,
    denied: true,
    requiresApproval: false,
    requiredApprovals: 0,
    effectiveRiskTier: PolicyRiskTier.Denied,
    matchedRuleIds: data.matchedRuleIds || [],
    reasons: [
      {
        code: data.code,
        effect: PolicyDecisionEffect.Deny,
        message: data.message,
      },
    ],
    summary: data.message,
    separationOfDuties: {
      requiredApprovals: 0,
      requireDistinctApprovers: false,
      disallowRequesterSelfApproval: false,
      ...(data.requesterUserId
        ? { requesterUserId: data.requesterUserId }
        : {}),
      approvedByUserIds: data.approvedByUserIds || [],
      eligibleApproverUserIds: [],
      satisfiedApprovals: 0,
      isSatisfied: false,
    },
    evaluatedAt: data.evaluatedAt,
    failClosed: true,
  };
}

function matchesRuleScope(data: {
  request: PolicyEvaluationRequest;
  effectiveRiskTier: PolicyRiskTier;
  normalizedFilePaths: Array<string>;
  scope: PolicyRuleScope;
}): boolean {
  const { request, effectiveRiskTier, normalizedFilePaths, scope } = data;
  const target: PolicyTarget = request.target || {};

  if (
    scope.planes &&
    scope.planes.length > 0 &&
    !scope.planes.includes(request.plane)
  ) {
    return false;
  }

  if (
    scope.actions &&
    scope.actions.length > 0 &&
    !matchAnyPolicyGlob(scope.actions, request.action)
  ) {
    return false;
  }

  if (
    scope.minRiskTier &&
    POLICY_RISK_TIER_RANK[effectiveRiskTier] <
      POLICY_RISK_TIER_RANK[scope.minRiskTier]
  ) {
    return false;
  }

  if (
    scope.categories &&
    scope.categories.length > 0 &&
    (!request.category || !scope.categories.includes(request.category))
  ) {
    return false;
  }

  if (
    scope.repositories &&
    scope.repositories.length > 0 &&
    !matchAnyPolicyGlob(scope.repositories, target.repository)
  ) {
    return false;
  }

  if (
    scope.branches &&
    scope.branches.length > 0 &&
    !matchAnyPolicyGlob(scope.branches, target.branchName)
  ) {
    return false;
  }

  if (scope.filePaths && scope.filePaths.length > 0) {
    const anyFileMatches: boolean = normalizedFilePaths.some(
      (filePath: string): boolean => {
        return matchAnyPolicyGlob(scope.filePaths!, filePath);
      },
    );
    if (!anyFileMatches) {
      return false;
    }
  }

  if (
    scope.namespaces &&
    scope.namespaces.length > 0 &&
    !matchAnyPolicyGlob(scope.namespaces, target.namespace)
  ) {
    return false;
  }

  if (
    scope.environments &&
    scope.environments.length > 0 &&
    !matchAnyPolicyGlob(scope.environments, target.environment)
  ) {
    return false;
  }

  if (
    scope.resourceTypes &&
    scope.resourceTypes.length > 0 &&
    !matchAnyPolicyGlob(scope.resourceTypes, target.resourceType)
  ) {
    return false;
  }

  if (
    scope.resourceIds &&
    scope.resourceIds.length > 0 &&
    !matchAnyPolicyGlob(scope.resourceIds, target.resourceId)
  ) {
    return false;
  }

  if (
    scope.mcpServerNames &&
    scope.mcpServerNames.length > 0 &&
    !matchAnyPolicyGlob(scope.mcpServerNames, target.mcpServerName)
  ) {
    return false;
  }

  if (
    scope.mcpToolNames &&
    scope.mcpToolNames.length > 0 &&
    !matchAnyPolicyGlob(scope.mcpToolNames, target.mcpToolName)
  ) {
    return false;
  }

  return true;
}

function defaultReasonCodeForEffect(
  effect: PolicyDecisionEffect,
): PolicyDecisionReasonCode {
  switch (effect) {
    case PolicyDecisionEffect.Deny:
      return PolicyDecisionReasonCode.DeniedByRule;
    case PolicyDecisionEffect.RequireTwoPersonApproval:
      return PolicyDecisionReasonCode.RuleRequiresTwoPersonApproval;
    case PolicyDecisionEffect.RequireApproval:
      return PolicyDecisionReasonCode.RuleRequiresApproval;
    case PolicyDecisionEffect.Allow:
      return PolicyDecisionReasonCode.AllowedByRule;
  }
}

function defaultRuleMessage(rule: PolicyRule): string {
  const label: string = rule.name?.trim() || rule.id;
  switch (rule.effect) {
    case PolicyDecisionEffect.Deny:
      return `Action denied by policy rule "${label}".`;
    case PolicyDecisionEffect.RequireTwoPersonApproval:
      return `Action requires two-person approval under policy rule "${label}".`;
    case PolicyDecisionEffect.RequireApproval:
      return `Action requires human approval under policy rule "${label}".`;
    case PolicyDecisionEffect.Allow:
      return `Action explicitly allowed by policy rule "${label}".`;
  }
}

function windowAppliesToRequest(
  window: PolicyChangeFreezeWindow,
  request: PolicyEvaluationRequest,
  evaluatedAtMs: number,
): boolean {
  const startMs: number = Date.parse(window.startsAt);
  const endMs: number = Date.parse(window.endsAt);

  if (evaluatedAtMs < startMs || evaluatedAtMs > endMs) {
    return false;
  }

  if (
    window.planes &&
    window.planes.length > 0 &&
    !window.planes.includes(request.plane)
  ) {
    return false;
  }

  const target: PolicyTarget = request.target || {};

  if (
    window.environments &&
    window.environments.length > 0 &&
    !matchAnyPolicyGlob(window.environments, target.environment)
  ) {
    return false;
  }

  if (
    window.namespaces &&
    window.namespaces.length > 0 &&
    !matchAnyPolicyGlob(window.namespaces, target.namespace)
  ) {
    return false;
  }

  if (
    window.repositories &&
    window.repositories.length > 0 &&
    !matchAnyPolicyGlob(window.repositories, target.repository)
  ) {
    return false;
  }

  return true;
}

function normalizeUserIds(rawIds: Array<string> | undefined): {
  unique: Array<string>;
  hadDuplicates: boolean;
} {
  if (!Array.isArray(rawIds)) {
    return { unique: [], hadDuplicates: false };
  }

  const unique: Array<string> = [];
  const seen: Set<string> = new Set<string>();
  let hadDuplicates: boolean = false;

  for (const rawId of rawIds) {
    if (typeof rawId !== "string") {
      continue;
    }
    const normalized: string = rawId.trim().toLowerCase();
    if (!normalized) {
      continue;
    }
    if (seen.has(normalized)) {
      hadDuplicates = true;
      continue;
    }
    seen.add(normalized);
    unique.push(normalized);
  }

  return { unique, hadDuplicates };
}

function buildSummary(data: {
  effect: PolicyDecisionEffect;
  allowed: boolean;
  reasons: Array<PolicyDecisionReason>;
  separationOfDuties: PolicySeparationOfDuties;
}): string {
  const { effect, allowed, reasons, separationOfDuties } = data;

  if (effect === PolicyDecisionEffect.Allow) {
    return (
      reasons.find((r: PolicyDecisionReason): boolean => {
        return r.effect === PolicyDecisionEffect.Allow;
      })?.message || "Allowed by policy gateway."
    );
  }

  if (effect === PolicyDecisionEffect.Deny) {
    const denyReasons: Array<PolicyDecisionReason> = reasons.filter(
      (r: PolicyDecisionReason): boolean => {
        return r.effect === PolicyDecisionEffect.Deny;
      },
    );
    return (
      denyReasons[0]?.message || "Action denied by the unified policy gateway."
    );
  }

  if (allowed) {
    return `Action permitted after satisfying ${separationOfDuties.requiredApprovals}-person approval policy.`;
  }

  const sodViolation: PolicyDecisionReason | undefined = reasons.find(
    (r: PolicyDecisionReason): boolean => {
      return r.code === PolicyDecisionReasonCode.SeparationOfDutiesViolation;
    },
  );
  if (sodViolation) {
    return sodViolation.message;
  }

  const matchingReason: PolicyDecisionReason | undefined = reasons.find(
    (r: PolicyDecisionReason): boolean => {
      return r.effect === effect;
    },
  );

  if (matchingReason) {
    return matchingReason.message;
  }

  return effect === PolicyDecisionEffect.RequireTwoPersonApproval
    ? "Action requires approval from two distinct people before execution."
    : "Action requires human approval before execution.";
}

export default class PolicyGatewayEvaluator {
  public static evaluate(
    request: PolicyEvaluationRequest,
    context: PolicyEvaluationContext = {},
  ): PolicyEvaluationDecision {
    const fallbackNow: string = new Date().toISOString();

    try {
      // ---- Step 0: Fail-closed validation of request & context ---------------
      if (!request || typeof request !== "object" || Array.isArray(request)) {
        return buildFailClosedDecision({
          code: PolicyDecisionReasonCode.MalformedRequest,
          message: "Policy evaluation request must be an object.",
          evaluatedAt: fallbackNow,
        });
      }

      let evaluatedAt: string = fallbackNow;
      if (request.evaluatedAt !== undefined) {
        if (
          typeof request.evaluatedAt !== "string" ||
          !Number.isFinite(Date.parse(request.evaluatedAt))
        ) {
          return buildFailClosedDecision({
            code: PolicyDecisionReasonCode.MalformedRequest,
            message:
              "Policy evaluation request has an invalid evaluatedAt timestamp.",
            evaluatedAt: fallbackNow,
          });
        }
        evaluatedAt = new Date(Date.parse(request.evaluatedAt)).toISOString();
      }

      if (
        typeof request.projectId !== "string" ||
        request.projectId.trim().length === 0 ||
        request.projectId.length > MAX_PROJECT_ID_LENGTH
      ) {
        return buildFailClosedDecision({
          code: PolicyDecisionReasonCode.MalformedRequest,
          message: "Policy evaluation request is missing a valid projectId.",
          evaluatedAt,
        });
      }

      if (
        typeof request.plane !== "string" ||
        !VALID_PLANES.has(request.plane)
      ) {
        return buildFailClosedDecision({
          code: PolicyDecisionReasonCode.MalformedRequest,
          message: `Policy evaluation request has an unsupported execution plane "${String(request.plane)}".`,
          evaluatedAt,
        });
      }

      if (
        typeof request.action !== "string" ||
        request.action.trim().length === 0 ||
        request.action.length > MAX_ACTION_LENGTH
      ) {
        return buildFailClosedDecision({
          code: PolicyDecisionReasonCode.MalformedRequest,
          message: "Policy evaluation request is missing a valid action name.",
          evaluatedAt,
        });
      }

      if (
        typeof request.riskTier !== "string" ||
        !VALID_RISK_TIERS.has(request.riskTier)
      ) {
        return buildFailClosedDecision({
          code: PolicyDecisionReasonCode.MalformedRequest,
          message: `Policy evaluation request has an invalid risk tier "${String(request.riskTier)}".`,
          evaluatedAt,
        });
      }

      if (
        request.category !== undefined &&
        !VALID_CATEGORIES.has(request.category)
      ) {
        return buildFailClosedDecision({
          code: PolicyDecisionReasonCode.MalformedRequest,
          message: `Policy evaluation request has an invalid category "${String(request.category)}".`,
          evaluatedAt,
        });
      }

      const normalizedFilePaths: Array<string> = [];
      if (request.target?.filePaths !== undefined) {
        if (!Array.isArray(request.target.filePaths)) {
          return buildFailClosedDecision({
            code: PolicyDecisionReasonCode.MalformedRequest,
            message: "Policy target filePaths must be an array of strings.",
            evaluatedAt,
          });
        }
        for (const rawPath of request.target.filePaths) {
          const parsed: NormalizedRepoPathResult =
            normalizePolicyFilePath(rawPath);
          if (!parsed.normalized) {
            return buildFailClosedDecision({
              code: PolicyDecisionReasonCode.MalformedRequest,
              message:
                parsed.error || "Policy target contains an invalid file path.",
              evaluatedAt,
            });
          }
          normalizedFilePaths.push(parsed.normalized);
        }
      }

      if (
        context === null ||
        typeof context !== "object" ||
        Array.isArray(context)
      ) {
        return buildFailClosedDecision({
          code: PolicyDecisionReasonCode.MalformedRule,
          message: "Policy evaluation context must be an object.",
          evaluatedAt,
        });
      }

      const rules: Array<PolicyRule> = context.rules || [];
      if (!Array.isArray(rules) || rules.length > MAX_RULES_PER_EVALUATION) {
        return buildFailClosedDecision({
          code: PolicyDecisionReasonCode.MalformedRule,
          message: `Policy rules list is invalid or exceeds ${MAX_RULES_PER_EVALUATION} rules.`,
          evaluatedAt,
        });
      }

      for (let i: number = 0; i < rules.length; i++) {
        const ruleError: string | null = validateRule(rules[i], i);
        if (ruleError) {
          const maybeId: unknown =
            rules[i] && typeof rules[i] === "object"
              ? (rules[i] as { id?: unknown }).id
              : undefined;
          return buildFailClosedDecision({
            code: PolicyDecisionReasonCode.MalformedRule,
            message: ruleError,
            evaluatedAt,
            matchedRuleIds:
              typeof maybeId === "string" && maybeId.trim() ? [maybeId] : [],
          });
        }
      }

      const freezeWindows: Array<PolicyChangeFreezeWindow> =
        context.changeFreezeWindows || [];
      if (
        !Array.isArray(freezeWindows) ||
        freezeWindows.length > MAX_FREEZE_WINDOWS_PER_EVALUATION
      ) {
        return buildFailClosedDecision({
          code: PolicyDecisionReasonCode.MalformedRule,
          message: `Change-freeze windows list is invalid or exceeds ${MAX_FREEZE_WINDOWS_PER_EVALUATION} entries.`,
          evaluatedAt,
        });
      }

      for (let i: number = 0; i < freezeWindows.length; i++) {
        const windowError: string | null = validateChangeFreezeWindow(
          freezeWindows[i],
          i,
        );
        if (windowError) {
          return buildFailClosedDecision({
            code: PolicyDecisionReasonCode.MalformedRule,
            message: windowError,
            evaluatedAt,
          });
        }
      }

      // ---- Step 1: Initialize evaluation state -----------------------------
      const evaluatedAtMs: number = Date.parse(evaluatedAt);
      const safety: PolicySafetyConfig = context.safety || {};
      const enforceInvariants: boolean =
        safety.enforceDefaultSafetyInvariants !== false;
      const isReadOnly: boolean = request.riskTier === PolicyRiskTier.Read;
      const isReliabilityFix: boolean =
        request.isReliabilityFix === true ||
        request.category === PolicyActionCategory.ReliabilityFix;
      const twoPersonForHighRisk: boolean =
        safety.requireTwoPersonApprovalForHighRisk ??
        context.requireTwoApprovalsForRiskierFixes ??
        false;
      const target: PolicyTarget = request.target || {};

      let effectiveRiskTier: PolicyRiskTier = request.riskTier;
      const effectState: { current: PolicyDecisionEffect } = {
        current: PolicyDecisionEffect.Allow,
      };
      const reasons: Array<PolicyDecisionReason> = [];
      const matchedRuleIds: Array<string> = [];

      const applyOutcome: (
        effect: PolicyDecisionEffect,
        reason: PolicyDecisionReason,
      ) => void = (
        effect: PolicyDecisionEffect,
        reason: PolicyDecisionReason,
      ): void => {
        reasons.push(reason);
        effectState.current = moreRestrictiveEffect(
          effectState.current,
          effect,
        );
      };

      if (request.riskTier === PolicyRiskTier.Denied) {
        applyOutcome(PolicyDecisionEffect.Deny, {
          code: PolicyDecisionReasonCode.DeniedRiskTier,
          effect: PolicyDecisionEffect.Deny,
          message:
            "Action is classified in the Denied risk tier and is never permitted.",
        });
      }

      // ---- Step 2: Built-in hard safety invariants (mutating actions) ------
      if (enforceInvariants && !isReadOnly) {
        // 2a. Protected & default branch invariant.
        if (target.branchName) {
          const protectedBranchPatterns: ReadonlyArray<string> =
            safety.protectedBranches || DEFAULT_PROTECTED_BRANCH_PATTERNS;
          const isDefaultBranch: boolean = Boolean(
            target.defaultBranchName &&
              target.branchName.trim().toLowerCase() ===
                target.defaultBranchName.trim().toLowerCase(),
          );
          const matchesProtectedPattern: boolean = matchAnyPolicyGlob(
            protectedBranchPatterns,
            target.branchName,
          );

          if (
            target.isBranchProtected === true ||
            isDefaultBranch ||
            matchesProtectedPattern
          ) {
            effectiveRiskTier = PolicyRiskTier.Denied;
            applyOutcome(PolicyDecisionEffect.Deny, {
              code: PolicyDecisionReasonCode.ProtectedBranch,
              effect: PolicyDecisionEffect.Deny,
              message: `Direct writes to protected branch "${target.branchName}" are denied by policy.`,
              details: {
                branchName: target.branchName,
                ...(target.defaultBranchName
                  ? { defaultBranchName: target.defaultBranchName }
                  : {}),
              },
            });
          }
        }

        // 2b. Sensitive path invariant (.github/workflows/*, terraform/*, secrets, keys).
        if (normalizedFilePaths.length > 0) {
          const sensitivePatterns: ReadonlyArray<string> =
            safety.sensitivePaths || DEFAULT_SENSITIVE_PATH_PATTERNS;
          const matchedSensitivePaths: Array<string> =
            normalizedFilePaths.filter((filePath: string): boolean => {
              return matchAnyPolicyGlob(sensitivePatterns, filePath);
            });

          if (matchedSensitivePaths.length > 0) {
            effectiveRiskTier = higherRiskTier(
              effectiveRiskTier,
              PolicyRiskTier.HighRiskWrite,
            );
            const pathEffect: PolicyDecisionEffect =
              safety.sensitivePathEffect ??
              PolicyDecisionEffect.RequireTwoPersonApproval;
            applyOutcome(pathEffect, {
              code: PolicyDecisionReasonCode.SensitivePath,
              effect: pathEffect,
              message: `Changes touching sensitive paths (${matchedSensitivePaths.slice(0, 3).join(", ")}) require elevated policy approval.`,
              details: {
                matchedPaths: matchedSensitivePaths,
              } as JSONObject,
            });
          }
        }

        // 2c. Protected Kubernetes / workload namespace invariant.
        if (target.namespace) {
          const protectedNamespaces: ReadonlyArray<string> =
            safety.protectedNamespaces || DEFAULT_PROTECTED_NAMESPACE_PATTERNS;

          if (matchAnyPolicyGlob(protectedNamespaces, target.namespace)) {
            const isControlPlane: boolean = matchAnyPolicyGlob(
              DEFAULT_CONTROL_PLANE_NAMESPACES,
              target.namespace,
            );

            if (isControlPlane) {
              effectiveRiskTier = higherRiskTier(
                effectiveRiskTier,
                PolicyRiskTier.HighRiskWrite,
              );
            }

            const nsEffect: PolicyDecisionEffect =
              safety.protectedNamespaceEffect ??
              (isControlPlane ||
              effectiveRiskTier === PolicyRiskTier.HighRiskWrite ||
              twoPersonForHighRisk
                ? PolicyDecisionEffect.RequireTwoPersonApproval
                : PolicyDecisionEffect.RequireApproval);

            applyOutcome(nsEffect, {
              code: PolicyDecisionReasonCode.ProtectedNamespace,
              effect: nsEffect,
              message: `Mutating actions in protected namespace "${target.namespace}" require ${
                nsEffect === PolicyDecisionEffect.RequireTwoPersonApproval
                  ? "two-person"
                  : "human"
              } approval.`,
              details: {
                namespace: target.namespace,
                isControlPlane,
              },
            });
          }
        }

        // 2d. Protected environment invariant (production, prod, prod-*).
        if (target.environment) {
          const protectedEnvs: ReadonlyArray<string> =
            safety.protectedEnvironments ||
            DEFAULT_PROTECTED_ENVIRONMENT_PATTERNS;

          if (matchAnyPolicyGlob(protectedEnvs, target.environment)) {
            const envEffect: PolicyDecisionEffect =
              safety.protectedEnvironmentEffect ??
              (effectiveRiskTier === PolicyRiskTier.HighRiskWrite ||
              twoPersonForHighRisk
                ? PolicyDecisionEffect.RequireTwoPersonApproval
                : PolicyDecisionEffect.RequireApproval);

            applyOutcome(envEffect, {
              code: PolicyDecisionReasonCode.ProtectedEnvironment,
              effect: envEffect,
              message: `Mutating actions targeting protected environment "${target.environment}" require ${
                envEffect === PolicyDecisionEffect.RequireTwoPersonApproval
                  ? "two-person"
                  : "human"
              } approval.`,
              details: {
                environment: target.environment,
              },
            });
          }
        }
      }

      // ---- Step 3: Change-freeze, incident-freeze, and error-budget gates ---
      if (!isReadOnly) {
        const defaultExemptReliability: boolean =
          safety.exemptReliabilityFixesDuringFreeze !== false;

        // 3a. Active maintenance / change-freeze windows.
        for (const window of freezeWindows) {
          if (!windowAppliesToRequest(window, request, evaluatedAtMs)) {
            continue;
          }

          const windowExempts: boolean =
            window.exemptReliabilityFixes ?? defaultExemptReliability;

          if (isReliabilityFix && windowExempts) {
            reasons.push({
              code: PolicyDecisionReasonCode.ReliabilityFixExemptedFromFreeze,
              effect: PolicyDecisionEffect.Allow,
              message: `Reliability fix exempted from active change-freeze window "${window.name}".`,
              details: {
                windowId: window.id,
                windowName: window.name,
              },
            });
            continue;
          }

          const freezeEffect: PolicyDecisionEffect =
            window.effect ?? PolicyDecisionEffect.Deny;
          applyOutcome(freezeEffect, {
            code: PolicyDecisionReasonCode.ChangeFreezeActive,
            effect: freezeEffect,
            message: `Action blocked by active change-freeze window "${window.name}".`,
            details: {
              windowId: window.id,
              windowName: window.name,
              startsAt: window.startsAt,
              endsAt: window.endsAt,
              ...(window.source ? { source: window.source } : {}),
            },
          });
        }

        // 3b. Active critical incident freeze.
        if (
          safety.enforceActiveIncidentFreeze !== false &&
          Array.isArray(context.activeIncidents) &&
          context.activeIncidents.length > 0
        ) {
          const matchingCriticalIncidents: Array<PolicyActiveIncident> =
            context.activeIncidents.filter(
              (incident: PolicyActiveIncident): boolean => {
                if (!incident || incident.isCritical === false) {
                  return false;
                }
                if (
                  incident.serviceIds &&
                  incident.serviceIds.length > 0 &&
                  target.serviceId
                ) {
                  return incident.serviceIds.some((id: string): boolean => {
                    return (
                      id.trim().toLowerCase() ===
                      target.serviceId!.trim().toLowerCase()
                    );
                  });
                }
                return true;
              },
            );

          if (matchingCriticalIncidents.length > 0) {
            if (isReliabilityFix && defaultExemptReliability) {
              reasons.push({
                code: PolicyDecisionReasonCode.ReliabilityFixExemptedFromFreeze,
                effect: PolicyDecisionEffect.Allow,
                message:
                  "Reliability fix exempted from active critical incident freeze.",
                details: {
                  incidentIds: matchingCriticalIncidents.map(
                    (i: PolicyActiveIncident): string => {
                      return i.id;
                    },
                  ),
                } as JSONObject,
              });
            } else {
              const incidentEffect: PolicyDecisionEffect =
                safety.activeIncidentFreezeEffect ?? PolicyDecisionEffect.Deny;
              const firstIncident: PolicyActiveIncident =
                matchingCriticalIncidents[0]!;
              applyOutcome(incidentEffect, {
                code: PolicyDecisionReasonCode.ActiveIncidentFreeze,
                effect: incidentEffect,
                message: `Action blocked during active critical incident freeze (${
                  firstIncident.title || firstIncident.id
                }).`,
                details: {
                  incidentIds: matchingCriticalIncidents.map(
                    (i: PolicyActiveIncident): string => {
                      return i.id;
                    },
                  ),
                } as JSONObject,
              });
            }
          }
        }

        // 3c. Extensible SLO error-budget freeze hook (P4.6).
        if (context.errorBudgetFreeze?.isFrozen === true) {
          const eb: NonNullable<PolicyEvaluationContext["errorBudgetFreeze"]> =
            context.errorBudgetFreeze;
          const targetServiceIds: Array<string> = [
            ...(target.serviceId ? [target.serviceId] : []),
            ...(Array.isArray(target.serviceIds) ? target.serviceIds : []),
          ]
            .map((id: string): string => {
              return id.trim().toLowerCase();
            })
            .filter(Boolean);
          const ebMatchesService: boolean =
            !eb.serviceId ||
            targetServiceIds.length === 0 ||
            targetServiceIds.includes(eb.serviceId.trim().toLowerCase());

          if (ebMatchesService) {
            const ebExempts: boolean =
              eb.exemptReliabilityFixes ?? defaultExemptReliability;
            const isExemptForErrorBudget: boolean =
              isReliabilityFix ||
              request.category === PolicyActionCategory.SecurityFix ||
              Boolean(eb.requestExemptedReason);

            if (isExemptForErrorBudget && ebExempts) {
              reasons.push({
                code: PolicyDecisionReasonCode.ReliabilityFixExemptedFromFreeze,
                effect: PolicyDecisionEffect.Allow,
                message: eb.requestExemptedReason
                  ? `Reliability/fix change exempted from SLO error-budget policy (${eb.requestExemptedReason}).`
                  : "Reliability fix exempted from SLO error-budget freeze.",
                details: {
                  ...(eb.sloId ? { sloId: eb.sloId } : {}),
                  ...(eb.sloName ? { sloName: eb.sloName } : {}),
                  ...(eb.activeTierName
                    ? { activeTierName: eb.activeTierName }
                    : {}),
                  ...(eb.tighteningMode
                    ? { tighteningMode: eb.tighteningMode }
                    : {}),
                },
              });
            } else {
              const ebEffect: PolicyDecisionEffect =
                eb.effect ?? PolicyDecisionEffect.Deny;
              applyOutcome(ebEffect, {
                code: PolicyDecisionReasonCode.ErrorBudgetFreeze,
                effect: ebEffect,
                message:
                  eb.reason ||
                  `Action blocked by exhausted SLO error budget${
                    eb.sloName ? ` (${eb.sloName})` : ""
                  }.`,
                details: {
                  ...(eb.sloId ? { sloId: eb.sloId } : {}),
                  ...(eb.sloName ? { sloName: eb.sloName } : {}),
                  ...(eb.serviceId ? { serviceId: eb.serviceId } : {}),
                  ...(eb.activeTierName
                    ? { activeTierName: eb.activeTierName }
                    : {}),
                  ...(eb.highestBurnRate !== undefined
                    ? { highestBurnRate: eb.highestBurnRate }
                    : {}),
                  ...(eb.deploymentsAllowed !== undefined
                    ? { deploymentsAllowed: eb.deploymentsAllowed }
                    : {}),
                  ...(eb.tighteningMode
                    ? { tighteningMode: eb.tighteningMode }
                    : {}),
                },
              });
            }
          }
        }
      }

      // ---- Step 4: Risk-tier baseline approval escalation ------------------
      if (!isReadOnly && effectiveRiskTier === PolicyRiskTier.HighRiskWrite) {
        if (twoPersonForHighRisk) {
          applyOutcome(PolicyDecisionEffect.RequireTwoPersonApproval, {
            code: PolicyDecisionReasonCode.RiskTierRequiresTwoPersonApproval,
            effect: PolicyDecisionEffect.RequireTwoPersonApproval,
            message:
              "High-risk write requires two-person approval under project policy.",
          });
        } else {
          applyOutcome(PolicyDecisionEffect.RequireApproval, {
            code: PolicyDecisionReasonCode.RiskTierRequiresApproval,
            effect: PolicyDecisionEffect.RequireApproval,
            message:
              "High-risk write requires human approval before execution.",
          });
        }
      }

      // ---- Step 5: Declarative rules (strict deny-overrides precedence) ----
      const sortedRules: Array<PolicyRule> = rules
        .filter((rule: PolicyRule): boolean => {
          return rule.enabled !== false;
        })
        .slice()
        .sort((a: PolicyRule, b: PolicyRule): number => {
          const priorityDiff: number =
            (a.priority ?? 1000) - (b.priority ?? 1000);
          if (priorityDiff !== 0) {
            return priorityDiff;
          }
          return a.id.localeCompare(b.id);
        });

      for (const rule of sortedRules) {
        const matched: boolean = matchesRuleScope({
          request,
          effectiveRiskTier,
          normalizedFilePaths,
          scope: rule.scope,
        });

        if (!matched) {
          continue;
        }

        if (
          rule.exemptReliabilityFixes === true &&
          isReliabilityFix &&
          rule.effect !== PolicyDecisionEffect.Allow
        ) {
          reasons.push({
            code: PolicyDecisionReasonCode.ReliabilityFixExemptedFromFreeze,
            effect: PolicyDecisionEffect.Allow,
            ruleId: rule.id,
            message: `Reliability fix exempted from policy rule "${rule.name || rule.id}".`,
          });
          continue;
        }

        matchedRuleIds.push(rule.id);

        if (rule.effect === PolicyDecisionEffect.Deny) {
          effectiveRiskTier = PolicyRiskTier.Denied;
        }

        applyOutcome(rule.effect, {
          code: rule.reasonCode || defaultReasonCodeForEffect(rule.effect),
          effect: rule.effect,
          ruleId: rule.id,
          message: rule.reason || defaultRuleMessage(rule),
        });
      }

      // ---- Step 6: Separation of duties & approval verification ------------
      const winningEffect: PolicyDecisionEffect = effectState.current;
      const requiredApprovals: number =
        winningEffect === PolicyDecisionEffect.RequireTwoPersonApproval
          ? 2
          : winningEffect === PolicyDecisionEffect.RequireApproval
            ? 1
            : 0;

      const requesterUserId: string | undefined =
        typeof request.actorUserId === "string" &&
        request.actorUserId.trim().length > 0
          ? request.actorUserId.trim().toLowerCase()
          : undefined;

      const {
        unique: distinctApprovers,
        hadDuplicates,
      }: { unique: Array<string>; hadDuplicates: boolean } = normalizeUserIds(
        request.approvedByUserIds,
      );

      const requireDistinctApprovers: boolean = requiredApprovals >= 2;
      const disallowRequesterSelfApproval: boolean =
        safety.disallowRequesterSelfApproval ?? requiredApprovals >= 2;

      const eligibleApproverUserIds: Array<string> = distinctApprovers.filter(
        (approverId: string): boolean => {
          if (
            disallowRequesterSelfApproval &&
            requesterUserId &&
            approverId === requesterUserId
          ) {
            return false;
          }
          return true;
        },
      );

      const requesterSelfApproved: boolean = Boolean(
        disallowRequesterSelfApproval &&
          requesterUserId &&
          distinctApprovers.includes(requesterUserId),
      );

      const isApprovalEffect: boolean =
        winningEffect === PolicyDecisionEffect.RequireApproval ||
        winningEffect === PolicyDecisionEffect.RequireTwoPersonApproval;

      if (
        isApprovalEffect &&
        eligibleApproverUserIds.length < requiredApprovals
      ) {
        if (requesterSelfApproved) {
          reasons.push({
            code: PolicyDecisionReasonCode.SeparationOfDutiesViolation,
            effect: winningEffect,
            message:
              requiredApprovals >= 2
                ? "Separation of duties requires two distinct approvers other than the requester."
                : "Separation of duties prohibits the requester from approving their own action.",
          });
        } else if (requireDistinctApprovers && hadDuplicates) {
          reasons.push({
            code: PolicyDecisionReasonCode.SeparationOfDutiesViolation,
            effect: winningEffect,
            message:
              "Two-person approval requires two distinct people; duplicate approvals from the same user do not count.",
          });
        }
      }

      const denied: boolean = winningEffect === PolicyDecisionEffect.Deny;
      const isSatisfied: boolean =
        winningEffect === PolicyDecisionEffect.Allow
          ? true
          : isApprovalEffect
            ? eligibleApproverUserIds.length >= requiredApprovals
            : false;

      const allowed: boolean = !denied && isSatisfied;
      const requiresApproval: boolean = isApprovalEffect && !isSatisfied;

      const separationOfDuties: PolicySeparationOfDuties = {
        requiredApprovals,
        requireDistinctApprovers,
        disallowRequesterSelfApproval,
        ...(requesterUserId ? { requesterUserId } : {}),
        approvedByUserIds: distinctApprovers,
        eligibleApproverUserIds,
        satisfiedApprovals: eligibleApproverUserIds.length,
        isSatisfied,
      };

      if (reasons.length === 0) {
        reasons.push({
          code: PolicyDecisionReasonCode.AllowedByDefault,
          effect: PolicyDecisionEffect.Allow,
          message: "Allowed by policy gateway.",
        });
      }

      const summary: string = buildSummary({
        effect: winningEffect,
        allowed,
        reasons,
        separationOfDuties,
      });

      return {
        effect: winningEffect,
        allowed,
        denied,
        requiresApproval,
        requiredApprovals,
        effectiveRiskTier,
        matchedRuleIds,
        reasons,
        summary,
        separationOfDuties,
        evaluatedAt,
        failClosed: false,
      };
    } catch (error) {
      return buildFailClosedDecision({
        code: PolicyDecisionReasonCode.PolicyEvaluationError,
        message: `Policy evaluation failed closed: ${
          error instanceof Error ? error.message : String(error)
        }.`,
        evaluatedAt: fallbackNow,
      });
    }
  }
}
