import { AutonomyTrustLevel } from "Common/Types/AI/AutonomyTrustLevel";
import CodeFixTaskType from "Common/Types/AI/CodeFixTaskType";
import {
  UnifiedApprovalEngine,
  UnifiedApprovalRiskLevel,
} from "Common/Types/Approval/UnifiedApproval";
import {
  PluralTemplate,
  translationKey,
} from "Common/UI/Utils/TranslateTemplate";

/*
 * Translatable copy and stable anchor identifiers for the Closed-Loop
 * Overview & Earned Autonomy command center (Issue #13223).
 */

export const CLOSED_LOOP_PENDING_APPROVALS_TEST_ID: string =
  "closed-loop-pending-approvals";
export const CLOSED_LOOP_FUNNEL_TEST_ID: string = "closed-loop-funnel";
export const CLOSED_LOOP_AUTONOMY_LANES_TEST_ID: string =
  "closed-loop-autonomy-lanes";
export const CLOSED_LOOP_MORE_SETTINGS_TEST_ID: string =
  "closed-loop-more-settings";

export const SAFETY_GUARDS_PLACE: string = "safety-guards";
export const RELATED_PAGES_PLACE: string = "related-pages";

export const CLOSED_LOOP_COPY: {
  loadError: string;
  unreadableResponse: string;
  whatFailedLoad: string;
  pendingApprovalsTitle: string;
  pendingApprovalsDescription: string;
  pendingApprovalsCount: PluralTemplate;
  approvalsProgressTemplate: string;
  approveButton: string;
  dismissButton: string;
  openLink: string;
  approvalApprovedToast: string;
  approvalDismissedToast: string;
  funnelTitle: string;
  funnelDescription: string;
  stepLabelTemplate: string;
  stepDetectedTitle: string;
  stepFixedTitle: string;
  stepVerifiedTitle: string;
  stepLessonsTitle: string;
  detectedWindowTemplate: string;
  fixedMergedSummary: string;
  openFixPullRequests: PluralTemplate;
  verifiedRateTemplate: string;
  regressedCount: PluralTemplate;
  waitingForVerdicts: string;
  lessonsSummary: string;
  noAccessFigureWords: string;
  openInsightsLink: string;
  openCodeTasksLink: string;
  openAiResultsLink: string;
  openRepositoriesLink: string;
  autonomyTitle: string;
  autonomyDescription: string;
  noLanesYetTitle: string;
  noLanesYetDescription: string;
  demotedBadge: string;
  cappedBadge: string;
  verifiedStreakCount: PluralTemplate;
  samplePullRequestsCount: PluralTemplate;
  laneVerifiedRateTemplate: string;
  nextLevelProgressTemplate: string;
  topLevelEarnedNote: string;
  autoMergeToggleTitle: string;
  tightenButton: string;
  loosenButton: string;
  cannotTightenTooltip: string;
  cannotLoosenDemotedTooltip: string;
  cannotLoosenNotEarnedTooltip: string;
  cannotManageTooltip: string;
  autonomyUpdatedToastTemplate: string;
  moreSettingsDescription: string;
  safetyGuardsTitle: string;
  safetyGuardsDescription: string;
  relatedPagesTitle: string;
  relatedPagesDescription: string;
  projectAiLabel: string;
  projectAiEnabledValue: string;
  projectAiPausedValue: string;
  // The switch could not be read: never said to be Enabled.
  projectAiUnknownValue: string;
  autoMergeOptInLabel: string;
  autoMergeOptInOnCount: PluralTemplate;
  autoMergeOptInOffValue: string;
  sloGateLabel: string;
  sloDeploymentsAllowedValue: string;
  sloFrozenCount: PluralTemplate;
  policyRulesLabel: string;
  policyRulesCount: PluralTemplate;
  // The AI rules could not be counted: never said to be none.
  policyRulesUnknownValue: string;
  productionReviewsLabel: string;
  productionReviewsCoverageTemplate: string;
  sandboxLabel: string;
  sandboxIsolatedValue: string;
  sandboxHostValue: string;
  sandboxUnconfiguredValue: string;
  // No Runner said, or the Runners could not be read: never Not configured.
  sandboxUnknownValue: string;
  relatedInsightsSettingsLink: string;
  relatedProjectAiSettingsLink: string;
  relatedCodeRepositoriesLink: string;
  relatedSlosLink: string;
  relatedAiResultsLink: string;
  partialDataNotice: string;
} = {
  loadError: translationKey("Could not load the closed-loop overview."),
  unreadableResponse: translationKey(
    "The closed-loop overview response could not be read.",
  ),
  whatFailedLoad: translationKey("The closed-loop overview could not load."),
  pendingApprovalsTitle: translationKey("Pending Approvals"),
  pendingApprovalsDescription: translationKey(
    "Review actions waiting for your approval before OneUptime proceeds.",
  ),
  pendingApprovalsCount: {
    one: "{{count}} pending",
    other: "{{count}} pending",
  },
  approvalsProgressTemplate: translationKey(
    "{{received}}/{{required}} approvals",
  ),
  approveButton: translationKey("Approve"),
  dismissButton: translationKey("Dismiss"),
  openLink: translationKey("Open"),
  approvalApprovedToast: translationKey("Approval recorded"),
  approvalDismissedToast: translationKey("Approval dismissed"),
  funnelTitle: translationKey("Closed-Loop Funnel"),
  funnelDescription: translationKey(
    "Track how OneUptime detects issues, fixes code, verifies production outcomes, and saves lessons.",
  ),
  stepLabelTemplate: translationKey("Step {{number}}"),
  stepDetectedTitle: translationKey("Detected"),
  stepFixedTitle: translationKey("Fixed"),
  stepVerifiedTitle: translationKey("Verified in Production"),
  stepLessonsTitle: translationKey("Lessons Learned"),
  detectedWindowTemplate: translationKey("In the last {{days}} days"),
  fixedMergedSummary: translationKey("Merged AI fix pull requests"),
  openFixPullRequests: {
    one: "{{count}} open fix pull request",
    other: "{{count}} open fix pull requests",
  },
  verifiedRateTemplate: translationKey("{{rate}}% verified"),
  regressedCount: {
    one: "{{count}} regressed",
    other: "{{count}} regressed",
  },
  waitingForVerdicts: translationKey("Waiting for production verdicts"),
  lessonsSummary: translationKey("Reusable repository rules saved"),
  noAccessFigureWords: translationKey("Not readable"),
  openInsightsLink: translationKey("Open Insights"),
  openCodeTasksLink: translationKey("Open Code Tasks"),
  openAiResultsLink: translationKey("Open AI Results"),
  openRepositoriesLink: translationKey("Open Repositories"),
  autonomyTitle: translationKey("Earned Autonomy"),
  autonomyDescription: translationKey(
    "Each fix lane earns higher autonomy from verified production outcomes and stays within earned limits.",
  ),
  noLanesYetTitle: translationKey("No autonomy lanes yet"),
  noLanesYetDescription: translationKey(
    "Connect a code repository and merge verified AI fixes to build earned autonomy.",
  ),
  demotedBadge: translationKey("Demoted"),
  cappedBadge: translationKey("Capped"),
  verifiedStreakCount: {
    one: "{{count}} verified streak",
    other: "{{count}} verified streak",
  },
  samplePullRequestsCount: {
    one: "{{count}} pull request",
    other: "{{count}} pull requests",
  },
  laneVerifiedRateTemplate: translationKey("{{rate}}% verified"),
  nextLevelProgressTemplate: translationKey(
    "Progress to {{level}}: {{met}}/{{total}} checks met",
  ),
  topLevelEarnedNote: translationKey(
    "Top earned level reached. Auto-merge still requires every policy, verification, and SLO gate to pass.",
  ),
  autoMergeToggleTitle: translationKey("Auto-merge into canary"),
  tightenButton: translationKey("Tighten"),
  loosenButton: translationKey("Loosen"),
  cannotTightenTooltip: translationKey(
    "This lane is already at Level 0: Manual.",
  ),
  cannotLoosenDemotedTooltip: translationKey(
    "Demoted after a production regression. Earn a clean verified streak before loosening.",
  ),
  cannotLoosenNotEarnedTooltip: translationKey(
    "Autonomy cannot exceed the level earned from verified production fixes.",
  ),
  cannotManageTooltip: translationKey(
    "Project Owner, Project Admin, or Edit Project permission is required to change autonomy.",
  ),
  autonomyUpdatedToastTemplate: translationKey("{{lane}} updated to {{level}}"),
  moreSettingsDescription: translationKey(
    "Safety guards, SLO deployment gates, runner sandbox status, and related configuration pages.",
  ),
  safetyGuardsTitle: translationKey("Safety Guards"),
  safetyGuardsDescription: translationKey(
    "Live guardrails checked before OneUptime applies or auto-merges changes.",
  ),
  relatedPagesTitle: translationKey("Related Pages"),
  relatedPagesDescription: translationKey(
    "Open the underlying configuration pages for insights, repositories, SLOs, and results.",
  ),
  projectAiLabel: translationKey("Project AI"),
  projectAiEnabledValue: translationKey("Enabled"),
  projectAiPausedValue: translationKey("Paused"),
  projectAiUnknownValue: translationKey("Unknown"),
  autoMergeOptInLabel: translationKey("Policy-Gated Auto-Merge"),
  autoMergeOptInOnCount: {
    one: "Enabled ({{count}} lane)",
    other: "Enabled ({{count}} lanes)",
  },
  autoMergeOptInOffValue: translationKey("Off"),
  sloGateLabel: translationKey("SLO Deployment Gate"),
  sloDeploymentsAllowedValue: translationKey("Deployments allowed"),
  sloFrozenCount: {
    one: "{{count}} SLO frozen",
    other: "{{count}} SLOs frozen",
  },
  policyRulesLabel: translationKey("Active Guardrail Rules"),
  policyRulesCount: {
    one: "{{count}} rule",
    other: "{{count}} rules",
  },
  policyRulesUnknownValue: translationKey("Unknown"),
  productionReviewsLabel: translationKey("Production Reviews"),
  productionReviewsCoverageTemplate: translationKey(
    "{{enabled}} of {{total}} repositories",
  ),
  sandboxLabel: translationKey("Runner Sandbox"),
  sandboxIsolatedValue: translationKey("Isolated container"),
  sandboxHostValue: translationKey("Host process"),
  sandboxUnconfiguredValue: translationKey("Not configured"),
  sandboxUnknownValue: translationKey("Unknown"),
  relatedInsightsSettingsLink: translationKey("AI Insights Settings"),
  relatedProjectAiSettingsLink: translationKey("Project AI Settings"),
  relatedCodeRepositoriesLink: translationKey("Code Repositories"),
  relatedSlosLink: translationKey("Service Level Objectives"),
  relatedAiResultsLink: translationKey("AI Results"),
  partialDataNotice: translationKey(
    "Some overview signals were temporarily unavailable and are shown once reachable.",
  ),
};

export const CLOSED_LOOP_LEVEL_LABELS: Readonly<
  Record<AutonomyTrustLevel, string>
> = {
  [AutonomyTrustLevel.Manual]: translationKey("Level 0: Manual"),
  [AutonomyTrustLevel.AutoPullRequest]: translationKey("Level 1: Auto-PR"),
  [AutonomyTrustLevel.AutoPullRequestWithCiRepair]: translationKey(
    "Level 2: Auto-PR + CI Self-Repair",
  ),
  [AutonomyTrustLevel.AutoMergeCanary]: translationKey(
    "Level 3: Policy-Gated Auto-Merge",
  ),
};

export const CLOSED_LOOP_LANE_LABELS_COPY: Readonly<
  Record<CodeFixTaskType, string>
> = {
  [CodeFixTaskType.FixException]: translationKey("Exception Fixes"),
  [CodeFixTaskType.ImproveInstrumentation]: translationKey(
    "Instrumentation Improvements",
  ),
  [CodeFixTaskType.ImproveLogging]: translationKey("Logging Hygiene"),
  [CodeFixTaskType.ImproveTracing]: translationKey("Tracing Hygiene"),
  [CodeFixTaskType.FixSensitiveDataInTelemetry]: translationKey(
    "Telemetry Leak Scrubbing",
  ),
  [CodeFixTaskType.ImproveExceptionHandling]:
    translationKey("Exception Handling"),
  [CodeFixTaskType.WriteRegressionTest]: translationKey("Regression Tests"),
  [CodeFixTaskType.FixPerformance]: translationKey("Performance Fixes"),
  [CodeFixTaskType.FixFromIncident]: translationKey(
    "Incident Root Cause Fixes",
  ),
  [CodeFixTaskType.GitHubIssueFix]: translationKey("GitHub Issue Fixes"),
  [CodeFixTaskType.GitHubPullRequestRevision]: translationKey(
    "Pull Request Revisions",
  ),
  [CodeFixTaskType.GitHubPullRequestReview]: translationKey(
    "Pull Request Reviews",
  ),
  [CodeFixTaskType.GitHubPullRequestProductionReview]:
    translationKey("Production Reviews"),
  [CodeFixTaskType.CodeRequest]: translationKey("Code Requests"),
  [CodeFixTaskType.FixInfrastructureCode]: translationKey(
    "Infrastructure Code Fixes",
  ),
  [CodeFixTaskType.FixRumUx]: translationKey("Frontend UX Fixes"),
  [CodeFixTaskType.FixCostOptimization]: translationKey(
    "Cost Optimization Fixes",
  ),
  [CodeFixTaskType.FixLlmQuality]: translationKey("LLM Quality & Eval Fixes"),
};

export const CLOSED_LOOP_ENGINE_LABELS_COPY: Readonly<
  Record<UnifiedApprovalEngine, string>
> = {
  [UnifiedApprovalEngine.AutoRemediation]: translationKey("Auto-Remediation"),
  [UnifiedApprovalEngine.RunbookStep]: translationKey("Runbook Step"),
  [UnifiedApprovalEngine.SecurityPlaybook]: translationKey("Security Playbook"),
  [UnifiedApprovalEngine.PublicNote]: translationKey("Public Note"),
  [UnifiedApprovalEngine.AskAi]: translationKey("Ask AI"),
  [UnifiedApprovalEngine.Workflow]: translationKey("Workflow"),
};

export const CLOSED_LOOP_RISK_LABELS_COPY: Readonly<
  Record<UnifiedApprovalRiskLevel, string>
> = {
  [UnifiedApprovalRiskLevel.Low]: translationKey("Low risk"),
  [UnifiedApprovalRiskLevel.Medium]: translationKey("Medium risk"),
  [UnifiedApprovalRiskLevel.High]: translationKey("High risk"),
  [UnifiedApprovalRiskLevel.Critical]: translationKey("Critical risk"),
};
