import { JSONObject } from "../JSON";

/*
 * UNIFIED G1 POLICY GATEWAY TYPES.
 *
 * Every mutating AI, code, infrastructure, runbook, workflow, progressive
 * delivery, and external MCP execution plane evaluates actions against this
 * shared contract before performing side effects.
 *
 * Design invariants:
 *   1. Strict deny-overrides precedence:
 *        Allow < RequireApproval < RequireTwoPersonApproval < Deny
 *   2. Fail-closed defaults: malformed requests, malformed rules, unreadable
 *      policy context, or evaluation errors ALWAYS produce Deny.
 *   3. Tamper-evident decision logging: every evaluation emits a structured
 *      PolicyAuditRecord chained via SHA-256 digests without requiring
 *      database schema changes.
 */

export enum PolicyRiskTier {
  Read = "Read",
  LowRiskWrite = "LowRiskWrite",
  StandardWrite = "StandardWrite",
  HighRiskWrite = "HighRiskWrite",
  Denied = "Denied",
}

export const POLICY_RISK_TIER_RANK: Readonly<Record<PolicyRiskTier, number>> = {
  [PolicyRiskTier.Read]: 0,
  [PolicyRiskTier.LowRiskWrite]: 1,
  [PolicyRiskTier.StandardWrite]: 2,
  [PolicyRiskTier.HighRiskWrite]: 3,
  [PolicyRiskTier.Denied]: 4,
};

export enum PolicyExecutionPlane {
  CodeWrite = "CodeWrite",
  InfraAgent = "InfraAgent",
  Runbook = "Runbook",
  Workflow = "Workflow",
  ExternalMcp = "ExternalMcp",
  AutoRemediation = "AutoRemediation",
  ProgressiveDelivery = "ProgressiveDelivery",
}

export enum PolicyDecisionEffect {
  Allow = "Allow",
  RequireApproval = "RequireApproval",
  RequireTwoPersonApproval = "RequireTwoPersonApproval",
  Deny = "Deny",
}

export const POLICY_DECISION_EFFECT_RANK: Readonly<
  Record<PolicyDecisionEffect, number>
> = {
  [PolicyDecisionEffect.Allow]: 0,
  [PolicyDecisionEffect.RequireApproval]: 1,
  [PolicyDecisionEffect.RequireTwoPersonApproval]: 2,
  [PolicyDecisionEffect.Deny]: 3,
};

export enum PolicyActionCategory {
  FeatureChange = "FeatureChange",
  ReliabilityFix = "ReliabilityFix",
  SecurityFix = "SecurityFix",
  ConfigurationChange = "ConfigurationChange",
  InfrastructureChange = "InfrastructureChange",
  Deployment = "Deployment",
  DiagnosticRead = "DiagnosticRead",
}

export enum PolicyDecisionReasonCode {
  AllowedByDefault = "AllowedByDefault",
  AllowedByRule = "AllowedByRule",
  DeniedRiskTier = "DeniedRiskTier",
  DeniedByRule = "DeniedByRule",
  ProtectedBranch = "ProtectedBranch",
  SensitivePath = "SensitivePath",
  ProtectedNamespace = "ProtectedNamespace",
  ProtectedEnvironment = "ProtectedEnvironment",
  ChangeFreezeActive = "ChangeFreezeActive",
  ActiveIncidentFreeze = "ActiveIncidentFreeze",
  ErrorBudgetFreeze = "ErrorBudgetFreeze",
  ReliabilityFixExemptedFromFreeze = "ReliabilityFixExemptedFromFreeze",
  RiskTierRequiresApproval = "RiskTierRequiresApproval",
  RiskTierRequiresTwoPersonApproval = "RiskTierRequiresTwoPersonApproval",
  RuleRequiresApproval = "RuleRequiresApproval",
  RuleRequiresTwoPersonApproval = "RuleRequiresTwoPersonApproval",
  SeparationOfDutiesViolation = "SeparationOfDutiesViolation",
  MalformedRequest = "MalformedRequest",
  MalformedRule = "MalformedRule",
  PolicyEvaluationError = "PolicyEvaluationError",
  PolicyContextUnavailable = "PolicyContextUnavailable",
}

export interface PolicyRuleScope {
  planes?: Array<PolicyExecutionPlane> | undefined;
  actions?: Array<string> | undefined;
  minRiskTier?: PolicyRiskTier | undefined;
  categories?: Array<PolicyActionCategory> | undefined;
  repositories?: Array<string> | undefined;
  branches?: Array<string> | undefined;
  filePaths?: Array<string> | undefined;
  namespaces?: Array<string> | undefined;
  environments?: Array<string> | undefined;
  resourceTypes?: Array<string> | undefined;
  resourceIds?: Array<string> | undefined;
  mcpServerNames?: Array<string> | undefined;
  mcpToolNames?: Array<string> | undefined;
}

export interface PolicyRule {
  id: string;
  name?: string | undefined;
  description?: string | undefined;
  enabled?: boolean | undefined;
  effect: PolicyDecisionEffect;
  reason?: string | undefined;
  reasonCode?: PolicyDecisionReasonCode | undefined;
  /*
   * Deterministic tie-breaker for matchedRuleIds ordering only.
   * Effect precedence ALWAYS enforces strict deny-overrides regardless of priority.
   */
  priority?: number | undefined;
  scope: PolicyRuleScope;
  // When true, reliability fixes bypass this rule's restriction.
  exemptReliabilityFixes?: boolean | undefined;
}

export interface PolicyChangeFreezeWindow {
  id: string;
  name: string;
  startsAt: string;
  endsAt: string;
  source?:
    | "ScheduledMaintenance"
    | "CustomFreeze"
    | "SloErrorBudget"
    | undefined;
  planes?: Array<PolicyExecutionPlane> | undefined;
  environments?: Array<string> | undefined;
  namespaces?: Array<string> | undefined;
  repositories?: Array<string> | undefined;
  // Defaults to true unless explicitly false.
  exemptReliabilityFixes?: boolean | undefined;
  // Defaults to PolicyDecisionEffect.Deny.
  effect?: PolicyDecisionEffect | undefined;
}

export interface PolicyActiveIncident {
  id: string;
  title?: string | undefined;
  severityName?: string | undefined;
  // Defaults to true when omitted so active critical incidents fail safe.
  isCritical?: boolean | undefined;
  serviceIds?: Array<string> | undefined;
  monitorIds?: Array<string> | undefined;
}

export type PolicyErrorBudgetTighteningMode =
  | "frozen"
  | "critical_burn"
  | "elevated_burn"
  | "caution_tier"
  | "none";

/*
 * Extensible hook for SLO error-budget deployment/change freeze policies (P4.6).
 */
export interface PolicyErrorBudgetFreezeStatus {
  isFrozen: boolean;
  reason?: string | undefined;
  serviceId?: string | undefined;
  sloId?: string | undefined;
  sloName?: string | undefined;
  exemptReliabilityFixes?: boolean | undefined;
  effect?: PolicyDecisionEffect | undefined;
  activeTierName?: string | undefined;
  highestBurnRate?: number | undefined;
  deploymentsAllowed?: boolean | undefined;
  tighteningMode?: PolicyErrorBudgetTighteningMode | undefined;
  requestExemptedReason?: string | undefined;
}

export interface PolicySafetyConfig {
  enforceDefaultSafetyInvariants?: boolean | undefined;
  protectedBranches?: Array<string> | undefined;
  sensitivePaths?: Array<string> | undefined;
  sensitivePathEffect?: PolicyDecisionEffect | undefined;
  protectedNamespaces?: Array<string> | undefined;
  protectedNamespaceEffect?: PolicyDecisionEffect | undefined;
  protectedEnvironments?: Array<string> | undefined;
  protectedEnvironmentEffect?: PolicyDecisionEffect | undefined;
  requireTwoPersonApprovalForHighRisk?: boolean | undefined;
  enforceActiveIncidentFreeze?: boolean | undefined;
  activeIncidentFreezeEffect?: PolicyDecisionEffect | undefined;
  exemptReliabilityFixesDuringFreeze?: boolean | undefined;
  disallowRequesterSelfApproval?: boolean | undefined;
}

export interface PolicyTarget {
  repository?: string | undefined;
  repositoryId?: string | undefined;
  branchName?: string | undefined;
  defaultBranchName?: string | undefined;
  isBranchProtected?: boolean | undefined;
  filePaths?: Array<string> | undefined;
  namespace?: string | undefined;
  environment?: string | undefined;
  resourceType?: string | undefined;
  resourceId?: string | undefined;
  resourceName?: string | undefined;
  mcpServerId?: string | undefined;
  mcpServerName?: string | undefined;
  mcpToolName?: string | undefined;
  runbookId?: string | undefined;
  workflowId?: string | undefined;
  serviceId?: string | undefined;
  serviceIds?: Array<string> | undefined;
  codeRepositoryId?: string | undefined;
}

export interface PolicyEvaluationRequest {
  projectId: string;
  plane: PolicyExecutionPlane;
  action: string;
  riskTier: PolicyRiskTier;
  category?: PolicyActionCategory | undefined;
  isReliabilityFix?: boolean | undefined;
  isAutomated?: boolean | undefined;
  actorUserId?: string | undefined;
  approvedByUserIds?: Array<string> | undefined;
  target?: PolicyTarget | undefined;
  // Explicit ISO-8601 timestamp for deterministic evaluation.
  evaluatedAt?: string | undefined;
  correlationId?: string | undefined;
  metadata?: JSONObject | undefined;
}

export interface PolicyEvaluationContext {
  rules?: Array<PolicyRule> | undefined;
  changeFreezeWindows?: Array<PolicyChangeFreezeWindow> | undefined;
  activeIncidents?: Array<PolicyActiveIncident> | undefined;
  errorBudgetFreeze?: PolicyErrorBudgetFreezeStatus | undefined;
  requireTwoApprovalsForRiskierFixes?: boolean | undefined;
  safety?: PolicySafetyConfig | undefined;
}

export interface PolicyDecisionReason {
  code: PolicyDecisionReasonCode;
  effect: PolicyDecisionEffect;
  message: string;
  ruleId?: string | undefined;
  details?: JSONObject | undefined;
}

export interface PolicySeparationOfDuties {
  requiredApprovals: number;
  requireDistinctApprovers: boolean;
  disallowRequesterSelfApproval: boolean;
  requesterUserId?: string | undefined;
  approvedByUserIds: Array<string>;
  eligibleApproverUserIds: Array<string>;
  satisfiedApprovals: number;
  isSatisfied: boolean;
}

export interface PolicyEvaluationDecision {
  effect: PolicyDecisionEffect;
  allowed: boolean;
  denied: boolean;
  requiresApproval: boolean;
  requiredApprovals: number;
  effectiveRiskTier: PolicyRiskTier;
  matchedRuleIds: Array<string>;
  reasons: Array<PolicyDecisionReason>;
  summary: string;
  separationOfDuties: PolicySeparationOfDuties;
  evaluatedAt: string;
  failClosed: boolean;
}

export const GENESIS_POLICY_DIGEST: string = "0".repeat(64);

export interface PolicyAuditRecord {
  recordId: string;
  sequence: number;
  projectId: string;
  evaluatedAt: string;
  plane: PolicyExecutionPlane;
  action: string;
  riskTier: PolicyRiskTier;
  effectiveRiskTier: PolicyRiskTier;
  effect: PolicyDecisionEffect;
  allowed: boolean;
  requiredApprovals: number;
  matchedRuleIds: Array<string>;
  reasonCodes: Array<PolicyDecisionReasonCode>;
  summary: string;
  failClosed: boolean;
  actorUserId?: string | undefined;
  approvedByUserIds?: Array<string> | undefined;
  targetSummary?: JSONObject | undefined;
  correlationId?: string | undefined;
  previousDigest: string;
  digest: string;
}

export interface PolicyGatewayEvaluationResult {
  decision: PolicyEvaluationDecision;
  auditRecord: PolicyAuditRecord;
}

export const DEFAULT_PROTECTED_BRANCH_PATTERNS: ReadonlyArray<string> = [
  "main",
  "master",
  "release",
  "release/*",
  "production",
  "prod",
];

export const DEFAULT_SENSITIVE_PATH_PATTERNS: ReadonlyArray<string> = [
  ".github/workflows/*",
  ".gitlab-ci.yml",
  ".gitlab-ci.yaml",
  "terraform/*",
  "**/*.tf",
  "**/*.tfvars",
  "**/.env",
  "**/.env.*",
  "**/secrets/*",
  "secrets/*",
  "**/*secret*.yaml",
  "**/*secret*.yml",
  "**/*secret*.json",
  "**/*secret*.env",
  "**/*.pem",
  "**/*.key",
  "**/id_rsa*",
  "**/kubeconfig",
  "**/*.kubeconfig",
];

export const DEFAULT_CONTROL_PLANE_NAMESPACES: ReadonlyArray<string> = [
  "kube-system",
  "kube-public",
  "kube-node-lease",
];

export const DEFAULT_PROTECTED_NAMESPACE_PATTERNS: ReadonlyArray<string> = [
  "kube-system",
  "kube-public",
  "kube-node-lease",
  "production",
  "prod",
  "prod-*",
];

export const DEFAULT_PROTECTED_ENVIRONMENT_PATTERNS: ReadonlyArray<string> = [
  "production",
  "prod",
  "prod-*",
];
