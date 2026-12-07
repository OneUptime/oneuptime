import { getAllEnvVars, IsBillingEnabled } from "../EnvironmentConfig";
import BaseService from "./BaseService";
import LlmProviderService from "./LlmProviderService";
import LlmLogService, { TokensUsedQuery } from "./LlmLogService";
import ProjectService, { CurrentPlan } from "./ProjectService";
import Project from "../../Models/DatabaseModels/Project";
import AIBillingService from "./AIBillingService";
import LLMService, {
  LLMProviderConfig,
  LLMCompletionResponse,
  LLMMessage,
  LLMToolCall,
  LLMToolDefinition,
} from "../Utils/LLM/LLMService";
import LLMCallTelemetry from "../Utils/LLM/LLMCallTelemetry";
import LLMPromptCacheKey from "../Utils/LLM/LLMPromptCacheKey";
import Telemetry from "../Utils/Telemetry";
import AppMetrics from "../Utils/Telemetry/AppMetrics";
import { Attributes, Span, trace } from "@opentelemetry/api";
import LlmProvider from "../../Models/DatabaseModels/LlmProvider";
import LlmLog from "../../Models/DatabaseModels/LlmLog";
import ColumnLength from "../../Types/Database/ColumnLength";
import LlmLogStatus from "../../Types/LlmLogStatus";
import ObjectID from "../../Types/ObjectID";
import OneUptimeDate from "../../Types/Date";
import BadDataException from "../../Types/Exception/BadDataException";
import PaymentRequiredException from "../../Types/Exception/PaymentRequiredException";
import SubscriptionPlan, {
  PlanType,
} from "../../Types/Billing/SubscriptionPlan";
import ProjectAiDailyLimits, {
  PROJECT_AI_DAILY_LIMIT_REACHED_AT_COLUMNS,
  PROJECT_AI_DAILY_LIMITS_LOCATION,
  ProjectAiDailyLimit,
  ProjectAiDailyLimitValues,
  ProjectAiDailyUsage,
} from "../../Types/AI/ProjectAiDailyLimits";
import AiTokenCount, { AiTokenUsageSum } from "../../Types/AI/AiTokenCount";
import { getRecordAiTokenLimitRunError } from "../../Types/AI/RecordAiTokenLimit";
import ProjectAiDailyLimitOwnerNotice from "../Utils/AI/ProjectAiDailyLimitOwnerNotice";
import AiDailyUsageCounter, {
  AiDailyUsageLane,
  AiDayUsage,
} from "../Utils/AI/AiDailyUsageCounter";
import AiCreditsUsedUpOwnerNotice from "../Utils/AI/AiCreditsUsedUpOwnerNotice";
import { PROJECT_AI_CREDITS_USED_UP_MESSAGE } from "../../Utils/Project/ProjectBalance";
import AutoRechargeState from "../../Types/Billing/AutoRechargeState";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import PromptText from "../../Utils/AI/PromptText";
import logger, { LogAttributes } from "../Utils/Logger";

/*
 * ============================ LlmLog feature labels ==========================
 *
 * EVERY constant below is a PERSISTED VALUE, not just a display string. Each
 * one is written verbatim into LlmLog.feature by the call site that owns it,
 * and the G4 daily autonomous token budget reads it back by matching those
 * PERSISTED STRINGS against AUTONOMOUS_AI_FEATURES:
 *
 *   SELECT SUM("totalTokens"), SUM("cachedInputTokens"), ... FROM "LlmLog"
 *    WHERE "projectId" = $1 AND "createdAt" >= $2 AND "feature" = ANY($3)
 *   -- LlmLogService.getTotalTokensUsedSince, $3 = AUTONOMOUS_AI_FEATURES,
 *   -- the sums counted by AiTokenCount
 *
 * So a label is a piece of the budget's ledger. Renaming one rewrites history:
 * rows written under the old label stop matching, usedTokensToday collapses
 * toward zero, and a project that had already exhausted its daily budget
 * silently gets a fresh full one — unbounded overspend, with no error anywhere.
 *
 * RENAMING A LABEL THEREFORE REQUIRES BOTH:
 *   1. a backfill migration rewriting LlmLog.feature on existing rows, and
 *   2. an entry in LEGACY_AUTONOMOUS_AI_FEATURES (below), so rows written
 *      under the old label during the deploy window still count.
 * Changing a value on its own is never safe.
 *
 * Every autonomous write site imports its label from here — no call site may
 * hardcode the literal. The list and the writers cannot drift apart, which
 * would otherwise leave a feature permanently outside the budget.
 */

/*
 * The LlmLog feature name for incident investigations (AIInvestigationEngine,
 * driven by IncidentInvestigationRunner) — fired automatically when an incident
 * is declared, so a monitor storm is a run storm.
 */
export const AI_INCIDENT_INVESTIGATION_FEATURE: string =
  "AI Incident Investigation";

/*
 * The LlmLog feature name for alert investigations (AlertInvestigationRunner).
 * Same engine as incidents, fired on alert creation.
 */
export const AI_ALERT_INVESTIGATION_FEATURE: string = "AI Alert Investigation";

/*
 * The LlmLog feature name for on-resolve investigation grading
 * (InvestigationGrader) — one constrained call per resolved incident, but
 * autonomous, so the budget covers it.
 */
export const AI_INVESTIGATION_GRADING_FEATURE: string =
  "AI Investigation Grading";

/*
 * The LlmLog feature name for the G6 structured confidence signal
 * (ConfidenceSignal) — one constrained call per completed investigation,
 * outside the per-run caps but inside this daily budget. A budget rejection
 * degrades the signal to "classification-failed" (per-consumer fail
 * directions), never a run failure.
 */
export const AI_CONFIDENCE_CLASSIFICATION_FEATURE: string =
  "AI Confidence Classification";

/*
 * The LlmLog feature name for the investigation TL;DR (InvestigationTldr) —
 * one constrained call per completed investigation that has an analysis,
 * outside the per-run caps but inside this daily budget. A budget rejection
 * (or any other failure) simply leaves the run without a TL;DR; the report
 * is still published and the panel omits the block.
 */
export const AI_INVESTIGATION_TLDR_FEATURE: string = "AI Investigation TLDR";

/*
 * The LlmLog feature name for server-mediated code-fix agent completions
 * (B4 Tier 0) — the in-house coding agent's tool loop routes every LLM call
 * through /ai-agent-data/llm-completion, which executes under this feature.
 */
export const AI_CODE_FIX_FEATURE: string = "AI Code Fix";

/** Metering and autonomous-budget feature name for workflow AI components. */
export const WORKFLOW_AI_FEATURE: string = "Workflow AI";

/*
 * The LlmLog feature name for OneUptime AI's read of a pull request's
 * production review (ProductionReviewAI): one constrained call per review,
 * started by every push to a pull request of a repository with Production
 * Review on - storm-shaped, and with no human in the loop.
 */
export const AI_PRODUCTION_REVIEW_FEATURE: string = "AI Production Review";

/*
 * The LlmLog feature name for OneUptime AI reading an incident call's
 * transcript (IncidentCallSummary): one request per part of the transcript,
 * started by a person adding it or asking for it to be read again. Not
 * autonomous - a person is behind every reading - so the daily limits of
 * the project cover it like any other request, and the autonomous budget
 * does not.
 */
export const AI_INCIDENT_CALL_SUMMARY_FEATURE: string = "Incident Call Summary";

/*
 * The LlmLog feature name for AI runbook steps. Runbooks are triggered by
 * incident/alert/maintenance rules, so these calls are storm-shaped: one
 * flapping monitor can start many executions.
 */
export const RUNBOOK_AI_STEP_FEATURE: string = "Runbook AI Step";

/*
 * The LlmLog feature name for per-insight triage: the budgeted, read-only
 * Investigation AIRun a newly filed AIInsight enqueues. Insights are filed by
 * deterministic detectors on a scheduled scan, so these runs are storm-shaped
 * by construction and fully autonomous.
 */
export const AI_INSIGHT_TRIAGE_FEATURE: string = "AI Insight Triage";

/*
 * The LlmLog feature name for auto-remediation planning: the read-only
 * RemediationPlan AIRun that picks the most applicable runbook for a matched
 * AI auto-remediation rule. Rules fire on incident/alert creation, so these
 * calls are storm-shaped — one flapping monitor can queue many plans.
 */
export const AI_REMEDIATION_PLANNING_FEATURE: string =
  "AI Remediation Planning";

/*
 * RemediationExecution AIRun for a rule with aiComposesCommands: the run
 * that investigates and composes (and, under a FullAuto allowlist, executes)
 * remediation commands. Fired by incident/alert creation with no human in
 * the loop — storm-shaped like planning, and budget-gated like it.
 */
export const AI_REMEDIATION_EXECUTION_FEATURE: string =
  "AI Remediation Execution";

/*
 * The LlmLog feature name for security case triage (SecurityCaseTriageRunner):
 * the read-only Investigation AIRun that reads a security case and writes
 * what it is, how likely it is to be real and what to do next. Fired when a
 * detection opens a case, with no human in the loop, so a burst of
 * detections is a burst of runs: the daily budget covers it. A person's
 * "Triage with AI" runs the same unattended loop, so it counts the same way.
 */
export const AI_SECURITY_CASE_TRIAGE_FEATURE: string =
  "AI Security Case Triage";

/*
 * The LlmLog feature name for Data Security's field suggestions
 * (DataSecurityFieldSuggestion): after a store's content scan, one
 * constrained call names the data type of the fields no detector placed,
 * from their names and the shapes of their values. Started by a scan, with
 * no human in the loop - every store's scan can start one.
 */
export const AI_DATA_SECURITY_FIELD_SUGGESTION_FEATURE: string =
  "AI Data Security Field Suggestion";

/*
 * The LlmLog feature name for OneUptime AI's verdicts on the Data Security
 * findings that wait for a person (DataSecurityFindingVerdicts, #10372):
 * after a store's scan, at most two constrained calls judge its Low
 * findings, the field suggestions and the findings with a sign of a wrong
 * match, from their facts and the team's earlier decisions - with no human
 * in the loop, and every store's scan can start one, so the daily budget
 * covers it. Its AI Logs rows keep no previews, as every Data Security
 * call's do not.
 */
export const AI_DATA_SECURITY_FINDING_VERDICTS_FEATURE: string =
  "AI Data Security Finding Verdicts";

/*
 * The LlmLog feature name for Explain with AI on a Data Security issue
 * (DataSecurityAPI): one request, started by a person on the issue's page
 * and answered while they wait. Not autonomous. Written since Explain
 * shipped, before labels were constants, so its value keeps that spelling:
 * stored labels are never renamed (#10361). Its AI Logs rows keep no
 * previews - which store holds what, and how it is exposed, is the issue's
 * to tell, and AI Logs are every Project Member's and Viewer's to read.
 */
export const AI_DATA_SECURITY_ISSUE_EXPLANATION_FEATURE: string =
  "DataSecurityIssueExplanation";

/*
 * The LlmLog feature name for OneUptime AI's own analysis of a new or
 * reopened Data Security issue (DataSecurityIssueAnalysis, #10364): the
 * explanation Explain with AI writes, written with no one pressing it, as
 * the project's Data Security AI rules say - out of the box, for every
 * Critical and High issue. A scan can open many issues at once, so the
 * daily budget covers it. Its AI Logs rows keep no previews, as Explain's
 * do not.
 */
export const AI_DATA_SECURITY_ISSUE_ANALYSIS_FEATURE: string =
  "AI Data Security Issue Analysis";

/*
 * The LlmLog feature name for OneUptime AI's owner proposals for data
 * stores (DataStoreOwnerPlanner, #10374): one constrained call per store
 * that has no owners, picking from the evidence of who owns it. Started
 * by an issue that opens, the day's new stores and a cloud connection's
 * first read - one read can find hundreds of stores - so the daily budget
 * covers it. Its AI Logs rows keep no previews, as every Data Security
 * call's do not.
 */
export const AI_DATA_SECURITY_STORE_OWNERS_FEATURE: string =
  "AI Data Security Store Owners";

/*
 * The LlmLog feature name for OneUptime AI's name for a group of Data
 * Security issues one mistake made (DataSecurityIssueGroupNaming, #10370):
 * one constrained call per group whose facts changed, written from those
 * facts only, after the grouping that follows an evaluation - with no one
 * pressing it, and one evaluation can form several groups, so the daily
 * budget covers it. Its AI Logs rows keep no previews, as every Data
 * Security call's do not.
 */
export const AI_DATA_SECURITY_ISSUE_GROUP_NAME_FEATURE: string =
  "AI Data Security Issue Group Name";

/*
 * The LlmLog feature name for the scrub rules OneUptime AI writes for the
 * telemetry findings no rule of Scrub It's can hide (ScrubRuleWriter,
 * #10366): one constrained call per issue it contains, from each finding's
 * data type, place, the names around it and the shapes of its values -
 * never a value. Started by an issue that opens, or a new finding of one,
 * so the daily budget covers it. Its AI Logs rows keep no previews, as
 * every Data Security call's do not.
 */
export const AI_DATA_SECURITY_SCRUB_RULES_FEATURE: string =
  "AI Data Security Scrub Rules";

/*
 * The LlmLog feature name for OneUptime AI's read of the Sensitive data
 * section of a pull request's production review (PullRequestLeakReview,
 * #10376): one constrained call per
 * review whose rules found sensitive data in the change, started by every
 * push to a pull request of a repository with Production Review on - so
 * storm-shaped, with no human in the loop. Its AI Logs rows keep no
 * previews, as every Data Security call's do not: the diff it reads is the
 * repository's, and the AI Logs are every Project Member's to read.
 */
export const AI_DATA_SECURITY_PULL_REQUEST_REVIEW_FEATURE: string =
  "AI Data Security Pull Request Review";

/*
 * The LlmLog feature name for OneUptime AI's drafts of a store's record of
 * processing (RecordOfProcessingDrafter, #10375) written on their own: one
 * constrained call per store with personal data whose drafts' facts
 * changed, in the daily run, with no one pressing it - a project can hold
 * hundreds of such stores - so the daily budget covers it. Its AI Logs
 * rows keep no previews, as every Data Security call's do not.
 */
export const AI_DATA_SECURITY_RECORD_DRAFT_FEATURE: string =
  "AI Data Security Record Draft";

/*
 * The same drafts when a person asks for one store's on Review Drafts
 * (#10375): one request, answered while they wait. Not autonomous - the
 * project's daily limits cover it like any other request.
 */
export const AI_DATA_SECURITY_RECORD_DRAFT_REQUEST_FEATURE: string =
  "AI Data Security Record Draft Request";

/*
 * The LlmLog feature name for a store's data protection impact assessment
 * (ImpactAssessmentDrafter, #10375): one request, started by a person on
 * the store's Impact Assessment and answered while they wait. Not
 * autonomous.
 */
export const AI_DATA_SECURITY_IMPACT_ASSESSMENT_FEATURE: string =
  "AI Data Security Impact Assessment";

/*
 * The LlmLog feature name for a framework's audit evidence
 * (AuditEvidenceDrafter, #10375): one request for the framework's
 * requirements, started by a person on its Audit Evidence and answered
 * while they wait. Not autonomous.
 */
export const AI_DATA_SECURITY_AUDIT_EVIDENCE_FEATURE: string =
  "AI Data Security Audit Evidence";

/*
 * The LlmLog feature name for the data types OneUptime AI drafts from the
 * fields scans could not place (DataTypeDiscovery, #10371): one constrained
 * call per group of fields that share an unknown shape across stores, from
 * their names and shapes - never a value - started by the scans that kept
 * them, with no one pressing it, so the daily budget covers it. Its AI Logs
 * rows keep no previews, as every Data Security call's do not.
 */
export const AI_DATA_SECURITY_DATA_TYPE_DRAFT_FEATURE: string =
  "AI Data Security Data Type Draft";

/*
 * The LlmLog feature name for Describe It on the data type form
 * (DataTypeFromSentence, #10371): one request, started by a person from a
 * sentence and the shapes of their examples - never the examples - and
 * answered while they wait. Not autonomous. Its AI Logs rows keep no
 * previews, as every Data Security call's do not.
 */
export const AI_DATA_SECURITY_DATA_TYPE_DESCRIBE_FEATURE: string =
  "AI Data Security Data Type Describe";

/*
 * The LlmLog feature name for a Data Security rule drafted from a sentence
 * (RuleFromSentence, #10378): one request, started by a person asking Ask
 * AI or an agent through the MCP server for a residency, owner or label
 * rule in their own words - never a store, a finding or a value - and
 * answered while they wait. Not autonomous. Its AI Logs rows keep no
 * previews, as every Data Security call's do not.
 */
export const AI_DATA_SECURITY_RULE_DRAFT_FEATURE: string =
  "AI Data Security Rule Draft";

/*
 * The LlmLog feature name for OneUptime AI's write-up of an exposure's
 * assessment (ExposureAssessmentDrafter, #10377) written on its own: one
 * constrained call per security case Data Security opens for a Critical
 * exposure of a store with Restricted or Confidential data, with no one
 * pressing it - one scan can open several - so the daily budget covers
 * it. Its AI Logs rows keep no previews, as every Data Security call's do
 * not.
 */
export const AI_DATA_SECURITY_EXPOSURE_ASSESSMENT_FEATURE: string =
  "AI Data Security Exposure Assessment";

/*
 * The same write-up when a person asks for it on a case's Was It a
 * Breach? card (#10377): one request, answered while they wait. Not
 * autonomous - the project's daily limits cover it like any other request.
 */
export const AI_DATA_SECURITY_EXPOSURE_ASSESSMENT_REQUEST_FEATURE: string =
  "AI Data Security Exposure Assessment Request";

/*
 * The LlmLog feature name for drafting a detection rule from a description
 * (DetectionRuleDraft): one request, started by a person on the Detection
 * Rules form and answered while they wait. Not autonomous - the project's
 * daily limits cover it like any other request, the autonomous budget does
 * not.
 */
export const AI_DETECTION_RULE_DRAFT_FEATURE: string =
  "AI Detection Rule Draft";

/*
 * The LlmLog feature name for writing a data check from a rule in a sentence
 * (DataCheckFromSentence): one request, started by a person on a table's
 * Checks tab and answered while they wait. Not autonomous, like a detection
 * rule's draft.
 */
export const AI_DATA_CHECK_DRAFT_FEATURE: string = "AI Data Check Draft";

/*
 * The LlmLog feature name for converting one query of a dashboard or an
 * alert rule being imported from Grafana, Prometheus or Datadog
 * (ImportQueryConversion): one request, started by a person on the
 * import's preview and answered while they wait. Not autonomous, like a
 * detection rule's draft.
 */
export const AI_IMPORT_QUERY_CONVERSION_FEATURE: string =
  "AI Import Query Conversion";

/*
 * The pre-rename values of the six labels that carried the "Sentinel" codename.
 * These are NOT written by anything any more — they exist only so the daily
 * budget keeps counting rows that ALREADY carry them:
 *
 *   - rows written by the old code during the deploy window (old and new pods
 *     serve traffic side by side, and the budget is a UTC-day sum, so the same
 *     day contains both labels); and
 *   - any row the backfill migration missed (it runs once, and rows can be
 *     written between the migration and the last old pod draining).
 *
 * Without them, the first deploy day hands every project a second full budget.
 *
 * SAFE TO DELETE once no LlmLog row carries an old label. Retention is the
 * clock: LlmLogService hard-deletes rows older than 30 days by createdAt — but
 * ONLY when billing is enabled. So on OneUptime cloud these entries are dead
 * weight 30 days after the deploy; on a self-hosted instance (no billing, no
 * retention sweep) LlmLog rows live forever, so they must stay until the
 * backfill migration has demonstrably rewritten every row.
 *
 * Carrying them costs nothing: AUTONOMOUS_AI_FEATURES is a pure match-list
 * (SQL `= ANY`, and an `.includes()` gate on the write path that no writer can
 * trip because no writer emits these strings any more).
 */
const LEGACY_SENTINEL_INCIDENT_INVESTIGATION_FEATURE: string =
  "Sentinel Incident Investigation";
const LEGACY_SENTINEL_ALERT_INVESTIGATION_FEATURE: string =
  "Sentinel Alert Investigation";
const LEGACY_SENTINEL_INVESTIGATION_GRADING_FEATURE: string =
  "Sentinel Investigation Grading";
const LEGACY_SENTINEL_CONFIDENCE_CLASSIFICATION_FEATURE: string =
  "Sentinel Confidence Classification";
const LEGACY_SENTINEL_CODE_FIX_FEATURE: string = "Sentinel Code Fix";
const LEGACY_SENTINEL_INSIGHT_TRIAGE_FEATURE: string =
  "Sentinel Insight Triage";

export const LEGACY_AUTONOMOUS_AI_FEATURES: Array<string> = [
  LEGACY_SENTINEL_INCIDENT_INVESTIGATION_FEATURE,
  LEGACY_SENTINEL_ALERT_INVESTIGATION_FEATURE,
  LEGACY_SENTINEL_INVESTIGATION_GRADING_FEATURE,
  LEGACY_SENTINEL_CONFIDENCE_CLASSIFICATION_FEATURE,
  LEGACY_SENTINEL_CODE_FIX_FEATURE,
  LEGACY_SENTINEL_INSIGHT_TRIAGE_FEATURE,
];

/*
 * Features that run WITHOUT a human in the loop. Incident-linked and
 * alert-linked calls use their respective daily token limits; subjectless
 * calls have no daily token limit. Interactive chat and
 * explicitly user-triggered AI are never budget-blocked.
 * Auto-postmortem is deliberately excluded for now: it is one call per
 * resolved incident, not storm-shaped; include it when it moves to the queue.
 *
 * THE ENTRIES ARE PERSISTED STRINGS — see the header comment above before
 * touching any of them. Built from the constants (never raw literals) so the
 * budget list and the write sites cannot drift.
 */
export const AUTONOMOUS_AI_FEATURES: Array<string> = [
  // Investigations: fired by incident/alert creation, fully unattended.
  AI_INCIDENT_INVESTIGATION_FEATURE,
  AI_ALERT_INVESTIGATION_FEATURE,
  // One constrained call per resolved incident (InvestigationGrader).
  AI_INVESTIGATION_GRADING_FEATURE,
  // One constrained call per completed investigation (ConfidenceSignal).
  AI_CONFIDENCE_CLASSIFICATION_FEATURE,
  /*
   * One constrained call per completed investigation that produced an
   * analysis (InvestigationTldr) — same storm shape as the classification
   * above, so the same daily budget must cover it.
   */
  AI_INVESTIGATION_TLDR_FEATURE,
  /*
   * Server-mediated code-fix agent completions (B4 Tier 0). Fix runs are
   * user-triggered, but the tool loop then runs unattended for up to ~40
   * calls — storm-shaped enough that the daily budget must cover it. The
   * per-run loop budgets (CodeFixAgentCompletion) cap a single run; this
   * daily subject lane caps all of them together.
   */
  AI_CODE_FIX_FEATURE,
  /*
   * AI runbook steps run unattended once the runbook starts, and rule
   * triggers make them storm-shaped (see the constant above) — even
   * manually started runs proceed without a human approving each LLM call.
   */
  RUNBOOK_AI_STEP_FEATURE,
  // Workflow components also execute without per-request human approval.
  WORKFLOW_AI_FEATURE,
  /*
   * Per-insight preventive triage (InsightTriageRunner). One read-only
   * Investigation run per new AIInsight, with no human in the loop —
   * a noisy scan tick can file several insights at once, so the daily
   * budget must cover these runs too.
   */
  AI_INSIGHT_TRIAGE_FEATURE,
  /*
   * Auto-remediation planning (RemediationPlanRunner). One read-only,
   * constrained call per AI-rule match, fired by incident/alert creation
   * with no human in the loop — storm-shaped by construction.
   */
  AI_REMEDIATION_PLANNING_FEATURE,
  /*
   * Auto-remediation command composition/execution
   * (RemediationExecutionRunner). Same trigger shape as planning, with a
   * run that may make as many tool calls as the fix needs — the daily subject
   * lane must cover it.
   */
  AI_REMEDIATION_EXECUTION_FEATURE,
  /*
   * Security case triage (SecurityCaseTriageRunner). One read-only run per
   * case a detection opens, with no human in the loop - a burst of
   * detections opens a burst of cases.
   */
  AI_SECURITY_CASE_TRIAGE_FEATURE,
  /*
   * A pull request's production review (ProductionReviewAI): one
   * constrained call per review, and every push to every pull request of a
   * repository with Production Review on starts one.
   */
  AI_PRODUCTION_REVIEW_FEATURE,
  /*
   * Data Security's field suggestions (DataSecurityFieldSuggestion): at
   * most one constrained call per store scan, started by the scan.
   */
  AI_DATA_SECURITY_FIELD_SUGGESTION_FEATURE,
  /*
   * OneUptime AI's verdicts on the findings that wait for a person
   * (DataSecurityFindingVerdicts): at most two constrained calls per store
   * scan, started by the scan.
   */
  AI_DATA_SECURITY_FINDING_VERDICTS_FEATURE,
  /*
   * OneUptime AI's analysis of a new Data Security issue
   * (DataSecurityIssueAnalysis): one constrained call per issue that opens,
   * and one scan can open many.
   */
  AI_DATA_SECURITY_ISSUE_ANALYSIS_FEATURE,
  /*
   * OneUptime AI's owner proposals for data stores (DataStoreOwnerPlanner):
   * one constrained call per store with no owners, and a cloud
   * connection's first read can find hundreds.
   */
  AI_DATA_SECURITY_STORE_OWNERS_FEATURE,
  /*
   * OneUptime AI's name for a group of Data Security issues
   * (DataSecurityIssueGroupNaming): one constrained call per group whose
   * facts changed, after each grouping.
   */
  AI_DATA_SECURITY_ISSUE_GROUP_NAME_FEATURE,
  /*
   * The scrub rules OneUptime AI writes for what Scrub It cannot cover
   * (ScrubRuleWriter, #10366): one constrained call per issue it contains.
   */
  AI_DATA_SECURITY_SCRUB_RULES_FEATURE,
  /*
   * The Sensitive data section of a pull request's production review
   * (PullRequestLeakReview): one constrained call per review
   * whose rules found something, and every push can start one.
   */
  AI_DATA_SECURITY_PULL_REQUEST_REVIEW_FEATURE,
  /*
   * OneUptime AI's drafts of a store's record of processing
   * (RecordOfProcessingDrafter, #10375) in the daily run: one constrained
   * call per store whose drafts' facts changed.
   */
  AI_DATA_SECURITY_RECORD_DRAFT_FEATURE,
  /*
   * The data types OneUptime AI drafts from the fields scans could not
   * place (DataTypeDiscovery, #10371): one constrained call per new group,
   * started by the scans that kept its fields.
   */
  AI_DATA_SECURITY_DATA_TYPE_DRAFT_FEATURE,
  /*
   * OneUptime AI's write-up of an exposure's assessment
   * (ExposureAssessmentDrafter, #10377) on its own: one constrained call
   * per case Data Security opens for a Critical exposure.
   */
  AI_DATA_SECURITY_EXPOSURE_ASSESSMENT_FEATURE,
  /*
   * Pre-rename labels. Keeps the budget honest for rows already persisted
   * under the old names — read the LEGACY_AUTONOMOUS_AI_FEATURES comment
   * before removing.
   */
  ...LEGACY_AUTONOMOUS_AI_FEATURES,
];

/*
 * Before subject-lane accounting shipped, the main investigation calls did
 * not persist incidentId/alertId (or aiRunId). Their feature label is the only
 * durable lane signal left on those rows. Keep these lists so a deployment
 * does not reset today's incident/alert spend or charge it to background work.
 */
const LEGACY_INCIDENT_LANE_FEATURES: Array<string> = [
  AI_INCIDENT_INVESTIGATION_FEATURE,
  AI_INVESTIGATION_GRADING_FEATURE,
  LEGACY_SENTINEL_INCIDENT_INVESTIGATION_FEATURE,
  LEGACY_SENTINEL_INVESTIGATION_GRADING_FEATURE,
];
const LEGACY_ALERT_LANE_FEATURES: Array<string> = [
  AI_ALERT_INVESTIGATION_FEATURE,
  LEGACY_SENTINEL_ALERT_INVESTIGATION_FEATURE,
];

/*
 * The lanes whose daily token limits a model call's tokens count against
 * (getAutonomousDailyBudgetStatus), as LlmLogService.getTotalTokensUsedSince
 * selects them: an autonomous call about an incident counts in the incident
 * lane, one about an alert in the alert lane, and one about neither in the
 * lane its legacy feature label names. A call about neither that a lane
 * holds only through its run's trigger is left to the AI Logs: the lane's
 * running count takes it in when it next sums them (AiDailyUsageCounter).
 */
export function getDailyUsageLanes(call: {
  feature: string;
  incidentId?: ObjectID | undefined;
  alertId?: ObjectID | undefined;
}): Array<AiDailyUsageLane> {
  if (!AUTONOMOUS_AI_FEATURES.includes(call.feature)) {
    return [];
  }

  if (call.incidentId || call.alertId) {
    if (call.incidentId && call.alertId) {
      return [];
    }

    return [
      call.incidentId ? AiDailyUsageLane.Incident : AiDailyUsageLane.Alert,
    ];
  }

  const lanes: Array<AiDailyUsageLane> = [];

  if (LEGACY_INCIDENT_LANE_FEATURES.includes(call.feature)) {
    lanes.push(AiDailyUsageLane.Incident);
  }

  if (LEGACY_ALERT_LANE_FEATURES.includes(call.feature)) {
    lanes.push(AiDailyUsageLane.Alert);
  }

  return lanes;
}

export interface AutonomousBudgetStatus {
  exhausted: boolean;
  // null when the project has no limit configured.
  limitInTokens: number | null;
  usedTokensToday: number;
}

/*
 * How long a synchronous "Generate with AI" endpoint may spend inside the
 * provider on a single attempt.
 *
 * These endpoints — incident and episode postmortems, and incident, alert and
 * scheduled-maintenance notes — hold the browser's HTTP connection open across
 * the whole completion and write nothing until it returns. nginx gives the
 * request 300s (`location /api` in Nginx/default.conf.template), so this MUST
 * stay strictly below that: whichever side gives up first decides what the
 * user reads. When the server wins, the browser gets the provider's own
 * explanation ("model not found", "connection refused", a rate limit). When
 * the proxy wins, it synthesizes a gateway error — a 504, or a 502 when the
 * app's hostname resolves to more than one address and nginx's retry also
 * fails — and getFriendlyMessage in Common/UI/Utils/API/API.ts turns BOTH of
 * those, and only those, into the generic "Error connecting to server. Please
 * try again in few minutes." That is exactly the report in GH#3434.
 *
 * The remaining ~60s of headroom pays for building the incident context and
 * writing the response. Callers pair this with `requestRetries: 0`: a second
 * full-length attempt cannot fit inside the proxy budget, and by the time it
 * began the browser would already have been handed a 504. The retry ladder is
 * still the right default for unattended work (LLMService.DEFAULT_REQUEST_
 * ATTEMPTS), which nothing here changes — a person watching a spinner can
 * simply press the button again, and now sees why they need to.
 */
export const INTERACTIVE_AI_GENERATION_TIMEOUT_IN_MS: number = 4 * 60 * 1000;

/*
 * The single wording for a refusal by the Project.enableAi kill switch. Every
 * surface that has to tell somebody AI is switched off imports this, so the
 * message a user reads in Slack, in Teams, on a runbook step and on a
 * "Generate with AI" button is the same sentence, and it always names the
 * screen where the switch can be turned back on.
 */
export const AI_DISABLED_MESSAGE: string =
  "AI features are disabled for this project. Enable them in Project Settings → AI → AI Features.";

/*
 * Why no AI run can start in a project whose OneUptime AI credits are used
 * up (getAiBalanceBlocker), in the words every surface that says so shares:
 * Auto Recharge is off (or has nothing to add) ...
 */
export const AI_BALANCE_INSUFFICIENT_MESSAGE: string =
  "This project's AI credit balance is used up and auto-recharge is off, so OneUptime AI cannot run.";

/*
 * ... or it is on, and its last charge failed: it tries the card again
 * after a while (AIBillingService), or as soon as somebody recharges by
 * hand.
 */
export const AI_AUTO_RECHARGE_FAILED_MESSAGE: string =
  "This project's AI credit balance is used up and auto-recharge could not add more, so OneUptime AI cannot run.";

/*
 * Where a project's own daily AI limits are set, as every refusal names it.
 */
export const PROJECT_DAILY_AI_LIMITS_LOCATION: string =
  PROJECT_AI_DAILY_LIMITS_LOCATION;

/*
 * What every refusal by a project's own daily AI limit says, in its first
 * words. The investigation engine reads it to tell this refusal - which no
 * retry can get past before midnight UTC - from a provider failure worth
 * retrying, so the words must stay as they are.
 */
export const PROJECT_DAILY_AI_LIMIT_REACHED_PATTERN: RegExp =
  /reached its daily AI (?:token|spend) limit/i;

/*
 * Where a project stands against its own daily AI limits (Project Settings
 * → AI → AI Features → More settings) for one piece of AI work: see
 * Types/AI/ProjectAiDailyLimits for what the limits mean.
 */
export interface ProjectAiDailyLimitStatus extends ProjectAiDailyLimitValues {
  // The limit that stops the work, or null when it may run.
  reachedLimit: ProjectAiDailyLimit | null;
  // Since midnight UTC. Zero when no limit applied, so nothing was counted.
  usage: ProjectAiDailyUsage;
  // Whether the spend limit counts for this work: it is billed.
  isSpendCounted: boolean;
  // When the count starts again: the next midnight UTC.
  resetsAt: Date;
  /*
   * When the reached limit last stopped AI before - its ...ReachedAt column
   * - as the project row carried it: null for never, undefined when the
   * row did not carry the column or nothing is reached. The owners' notice
   * reads it to tell, at no cost, that they were told today.
   */
  lastReachedAt?: Date | null | undefined;
}

/*
 * The one sentence that says a project's own daily AI limit stopped some AI
 * work: in the AI Logs, on a failed run, in Ask AI, in Slack and Microsoft
 * Teams, and from every "Generate with AI" button. It says which limit, how
 * much was used, when AI starts again, and who can change the limit and
 * where. It is said to whoever asked - who may not be one of the people who
 * can change the limit - so it names them rather than telling the reader
 * to (the project's owners are emailed with a link to the setting:
 * ProjectAiDailyLimitOwnerNotice).
 */
export const getProjectDailyLimitMessage: (
  status: Pick<
    ProjectAiDailyLimitStatus,
    "reachedLimit" | "tokenLimit" | "spendLimitInUSD" | "usage"
  >,
) => string = (
  status: Pick<
    ProjectAiDailyLimitStatus,
    "reachedLimit" | "tokenLimit" | "spendLimitInUSD" | "usage"
  >,
): string => {
  return `${ProjectAiDailyLimits.getReachedSentence(
    status,
  )} OneUptime AI starts again at midnight UTC. ${ProjectAiDailyLimits.getWhoCanChangeSentence()}`;
};

/*
 * What an AI Logs row holds in place of a preview, for a call that keeps
 * none (storeContentPreviews: false), and of a provider's error, for one
 * that keeps no error details (storeErrorDetails: false). A migration that
 * takes previews out of rows already written writes these same words
 * (RedactDataSecurityIssueExplanationLogs).
 */
export const LLM_LOG_PREVIEW_NOT_KEPT: string =
  "[Redacted — this content is private to the requesting user]";

export const LLM_LOG_PROVIDER_ERROR_WITHOUT_DETAILS: string =
  "The LLM provider request failed. Review the provider under Project Settings → AI → LLM Providers, then try again.";

export interface AILogRequest {
  projectId: ObjectID;
  userId?: ObjectID | undefined;
  feature: string; // e.g., "IncidentPostmortem", "IncidentNote"
  incidentId?: ObjectID | undefined;
  alertId?: ObjectID | undefined;
  scheduledMaintenanceId?: ObjectID | undefined;
  aiRunId?: ObjectID | undefined;
  /*
   * The Ask AI conversation (AIConversation) the call is part of. OneUptime's
   * own telemetry groups the calls of one conversation by it
   * (gen_ai.conversation.id), so a chat reads as one conversation across its
   * turns; a call without one is grouped by its aiRunId, so an investigation
   * or a code fix reads as one conversation too.
   */
  conversationId?: ObjectID | undefined;
  /*
   * When set, use this specific provider (validated against the project) rather
   * than the project default. Powers the in-chat provider/model switcher.
   */
  llmProviderId?: ObjectID | undefined;
  messages: Array<LLMMessage>;
  tools?: Array<LLMToolDefinition> | undefined;
  maxTokens?: number | undefined;
  temperature?: number | undefined;
  /** Per-attempt provider request timeout. */
  requestTimeoutInMs?: number | undefined;
  /** Provider retry count. A workflow uses zero to avoid duplicate billing. */
  requestRetries?: number | undefined;
  /**
   * Re-apply caller-owned model inputs and bounds after provider-level
   * additional parameters. This prevents unattended callers from having their
   * messages, tools, choice count, or output cap overridden centrally.
   */
  protectRequestParameters?: boolean | undefined;
  /**
   * When false, errors from the provider-execution phase are replaced with a
   * generic message before they reach application logs, traces, persisted LLM
   * logs, or the caller. Use this when a provider could echo private request
   * content in an error response.
   */
  storeErrorDetails?: boolean | undefined;
  /*
   * When false, prompt/response previews are NOT persisted to LlmLog.
   * Use for features whose content is private to a single user (e.g. AI
   * chat) — LlmLog is readable by all project members.
   */
  storeContentPreviews?: boolean | undefined;
  /*
   * When false, what the call sent and got is never recorded on its span in
   * OneUptime's own telemetry (LLMCallTelemetry), even where the server's
   * operator turned recording on: for a feature whose prompts only some of
   * the project may read, such as Data Security's (#10365), the operator's
   * telemetry is one more place they would be kept. The span still says
   * which model was called, its tokens, its cost and why it stopped.
   */
  recordContentInTelemetry?: boolean | undefined;
  /*
   * Send the messages exactly as given, embedded files included. Every
   * other call has them left out (PromptText.omitEmbeddedDataFromMessages):
   * a model reads text, and a screenshot is hundreds of kilobytes of base64
   * billed on every call. Only the coding agent sets this - its messages are
   * source files it reads and rewrites, where a data: URL in a stylesheet is
   * code that must survive the round trip.
   */
  keepEmbeddedData?: boolean | undefined;
  /*
   * A short, bounded call - a verdict, a grade, a pick from a list, a
   * title, a name - that a smaller model answers as well as the provider's
   * main one (#12383). It runs on the provider's Fast Model Name when one
   * is set, and on its Model Name otherwise. Set only where the call is
   * made; the calls that set it are listed in AIServiceFastModel.test.ts.
   * A feature label is no allowlist here: a postmortem's template pick
   * shares "Incident Postmortem" with the draft itself.
   */
  useFastModel?: boolean | undefined;
}

/*
 * The model a call runs on (#12383): the provider's Fast Model Name for a
 * call that asks for it and a provider that has one, else its Model Name -
 * which, left empty, leaves the model to the provider's type.
 */
export function getModelNameForCall(data: {
  provider: Pick<LlmProvider, "modelName" | "fastModelName">;
  useFastModel?: boolean | undefined;
}): string | undefined {
  const fastModelName: string = (data.provider.fastModelName || "").trim();

  if (data.useFastModel && fastModelName) {
    return fastModelName;
  }

  return data.provider.modelName || undefined;
}

/*
 * What a call is charged per million tokens (#12611): a call that runs on
 * the provider's Fast Model Name, its Fast Model Cost Per Million Tokens
 * when one is set; every other call, and a fast one while that is empty,
 * the provider's Cost Per Million Tokens.
 */
export function getCostPerMillionTokensForCall(data: {
  provider: Pick<
    LlmProvider,
    | "fastModelName"
    | "costPerMillionTokensInUSDCents"
    | "fastModelCostPerMillionTokensInUSDCents"
  >;
  useFastModel?: boolean | undefined;
}): number {
  const fastModelCost: number | null | undefined =
    data.provider.fastModelCostPerMillionTokensInUSDCents;

  if (
    data.useFastModel &&
    (data.provider.fastModelName || "").trim() &&
    typeof fastModelCost === "number" &&
    fastModelCost >= 0
  ) {
    return fastModelCost;
  }

  return data.provider.costPerMillionTokensInUSDCents || 0;
}

export interface AILogResponse {
  content: string;
  toolCalls?: Array<LLMToolCall> | undefined;
  /*
   * Why generation stopped, straight from the provider: "length" means the
   * output hit the token cap, so callers can surface truncation instead of
   * presenting a cut-off answer as complete.
   */
  stopReason?: LLMCompletionResponse["stopReason"];
  /*
   * Set when the reply carried the model's reasoning, which content leaves
   * out (LLMService.toAnswer): what joining the parts of one answer needs.
   */
  reasoning?: LLMCompletionResponse["reasoning"];
  llmLog: LlmLog;
}

export class Service extends BaseService {
  public constructor() {
    super();
  }

  /**
   * Assert the project-level `enableAi` kill switch, and nothing else.
   *
   * This is admission control, not the guarantee. The guarantee lives inside
   * executeWithLogging (see assertProjectAIEnabledOnRow), which no caller can
   * route around. What this buys on top is an EARLY refusal: the synchronous
   * "Generate with AI" endpoints call it before their context builders run,
   * so a project with AI off never pays for the expensive reads that only
   * exist to build a prompt nobody is allowed to send.
   *
   * Fails closed: a project row we cannot read is not a project we can
   * confirm has AI enabled, so a missing project is refused rather than
   * waved through.
   */
  @CaptureSpan()
  public async assertProjectAIEnabled(projectId: ObjectID): Promise<void> {
    const project: Project | null = await ProjectService.findOneById({
      id: projectId,
      select: { enableAi: true },
      props: { isRoot: true },
    });

    this.assertProjectAIEnabledOnRow(project);
  }

  /**
   * The toggle verdict itself, over an already-loaded row. Split out so the
   * one place that owns the rule is shared by every caller — the throwing
   * assert above, the non-throwing predicate below, and the backstop inside
   * executeWithLogging, which reads the row for its own reasons and must not
   * pay for a second read to ask the same question.
   */
  private assertProjectAIEnabledOnRow(project: Project | null): void {
    if (!project) {
      throw new BadDataException("Project not found.");
    }

    /*
     * Strictly `=== false`. The column is NOT NULL DEFAULT true, so an
     * undefined value here means "not selected", not "disabled", and must
     * keep working — same semantics as every other enableAi read.
     */
    if (project.enableAi === false) {
      throw new BadDataException(AI_DISABLED_MESSAGE);
    }
  }

  /**
   * The same verdict as assertProjectAIEnabled, as a boolean.
   *
   * For the autonomous, fire-and-forget lanes — on-resolve grading and
   * friends — where "this project has AI switched off" is not an error and
   * must not be logged as one. Those callers sit inside a catch that reports
   * failures, so letting the backstop throw would turn a deliberate,
   * correctly-configured setting into recurring error noise. They ask this
   * first and simply skip.
   *
   * Fails closed the same way: an unreadable project row answers false.
   */
  @CaptureSpan()
  public async isProjectAIEnabled(projectId: ObjectID): Promise<boolean> {
    try {
      await this.assertProjectAIEnabled(projectId);
      return true;
    } catch (err) {
      logger.debug(
        `Project AI toggle: ${projectId.toString()} may not use AI — ${err}`,
      );
      return false;
    }
  }

  /**
   * Assert the project-level feature, subscription, and payment gates shared by
   * background AI entry points. Provider availability, balance, and token
   * budgets are checked later by executeWithLogging so those failures are
   * captured in the metered LLM log.
   */
  @CaptureSpan()
  public async assertProjectCanUseAI(projectId: ObjectID): Promise<void> {
    /*
     * The kill switch and the plan read stay in flight together — the plan
     * read does not depend on the toggle's verdict. The ordering that matters
     * is still preserved: the unpaid and plan refusals below run only once
     * this resolves, so a project with AI switched off is refused for being
     * switched off, never for something billing has to say about it.
     */
    const [, planStatus]: [void, CurrentPlan] = await Promise.all([
      this.assertProjectAIEnabled(projectId),
      ProjectService.getCurrentPlan(projectId),
    ]);

    if (planStatus.isSubscriptionUnpaid) {
      throw new PaymentRequiredException(
        "Your subscription is unpaid. Please update your payment method to use AI in workflows.",
      );
    }

    if (
      planStatus.plan &&
      !SubscriptionPlan.isFeatureAccessibleOnCurrentPlan(
        PlanType.Growth,
        planStatus.plan,
        getAllEnvVars(),
      )
    ) {
      throw new PaymentRequiredException(
        "Please upgrade your plan to Growth to use AI in workflows.",
      );
    }
  }

  /*
   * Would an AI call in this project be refused for lack of AI credits?
   * Returns why (AI_BALANCE_INSUFFICIENT_MESSAGE, or
   * AI_AUTO_RECHARGE_FAILED_MESSAGE), or null when nothing about the balance
   * stands in the way. The same test executeWithLogging applies to every
   * call — billing is on, the project's provider is the OneUptime-hosted
   * (global) one and it has a per-token cost, the balance is at or below
   * zero, and Auto Recharge cannot refill it first. With Auto Recharge on
   * and set up, a call that finds the credits used up recharges them and
   * then runs, so an empty balance there is no blocker - unless its last
   * charge failed, when the call is refused until it may try the card again
   * (AIBillingService.getAutoRechargeState).
   *
   * Asked in advance by the readiness checks (the cluster AI status, the
   * investigation eligibility), so "out of credits" is said once, up front,
   * instead of as a failed run per incident. A blocker it finds tells the
   * project's owners, the first time the credits ran out
   * (AiCreditsUsedUpOwnerNotice). Takes the provider when the caller
   * already resolved it, to spare a second lookup.
   */
  @CaptureSpan()
  public async getAiBalanceBlocker(data: {
    projectId: ObjectID;
    llmProvider?: LlmProvider | null | undefined;
  }): Promise<string | null> {
    if (!IsBillingEnabled) {
      return null;
    }

    const llmProvider: LlmProvider | null =
      data.llmProvider !== undefined
        ? data.llmProvider
        : await LlmProviderService.getLLMProviderForProject(data.projectId);

    // No provider is its own blocker, reported as such by the callers.
    if (
      !llmProvider ||
      llmProvider.isGlobalLlm !== true ||
      (llmProvider.costPerMillionTokensInUSDCents || 0) <= 0
    ) {
      return null;
    }

    const project: Project | null = await ProjectService.findOneById({
      id: data.projectId,
      select: {
        aiCurrentBalanceInUSDCents: true,
        enableAutoRechargeAiBalance: true,
        autoAiRechargeByBalanceInUSD: true,
        autoRechargeAiWhenCurrentBalanceFallsInUSD: true,
        // Whether the owners were told: telling them costs no extra read.
        lowAiBalanceNotificationSentToOwners: true,
      },
      props: { isRoot: true },
    });

    if (!project) {
      return null;
    }

    if ((project.aiCurrentBalanceInUSDCents || 0) > 0) {
      return null;
    }

    const autoRecharge: AutoRechargeState =
      await AIBillingService.getAutoRechargeState({
        projectId: data.projectId,
        project,
      });

    // The next billed call recharges the credits first, then runs.
    if (autoRecharge === AutoRechargeState.Ready) {
      return null;
    }

    await this.tellOwnersAiCreditsUsedUp({
      projectId: data.projectId,
      isAutoRechargeOn: autoRecharge === AutoRechargeState.Failed,
      alreadyTold: project.lowAiBalanceNotificationSentToOwners,
    });

    return autoRecharge === AutoRechargeState.Failed
      ? AI_AUTO_RECHARGE_FAILED_MESSAGE
      : AI_BALANCE_INSUFFICIENT_MESSAGE;
  }

  /*
   * The project's owners hear that its AI credits are used up, the first
   * time since they were last added (AiCreditsUsedUpOwnerNotice). Never
   * throws: whatever the caller was doing - refusing a call, skipping an
   * investigation - it goes on doing.
   */
  private async tellOwnersAiCreditsUsedUp(data: {
    projectId: ObjectID;
    isAutoRechargeOn: boolean;
    alreadyTold?: boolean | undefined;
  }): Promise<void> {
    try {
      await AiCreditsUsedUpOwnerNotice.notifyIfFirst(data);
    } catch (error) {
      logger.error(
        `AI: could not tell the owners of project ${data.projectId.toString()} that its AI credits are used up: ${error}`,
      );
    }
  }

  /*
   * Auto Recharge before a billed call that found the credits used up: the
   * balance it leaves, which the call then runs on. A recharge that fails
   * (the owners are told, once a day) leaves the balance as it was, and the
   * call is refused.
   */
  private async rechargeUsedUpAiCredits(data: {
    projectId: ObjectID;
    balanceInUSDCents: number;
  }): Promise<number> {
    try {
      return await AIBillingService.rechargeIfBalanceIsLow(data.projectId);
    } catch (error) {
      logger.error(
        `AI: Auto Recharge could not refill the used-up AI credits of project ${data.projectId.toString()}: ${error}`,
      );
      return data.balanceInUSDCents;
    }
  }

  /*
   * After every call billed to the AI credits: Auto Recharge tops them up
   * if they are low, and when this call spent the last of them and nothing
   * refilled them, the owners hear of it now - before anyone is refused.
   * Runs after the call has answered; never throws.
   */
  private async afterBilledCall(data: {
    projectId: ObjectID;
    userId?: ObjectID | undefined;
  }): Promise<void> {
    let balanceInUSDCents: number | null = null;

    try {
      balanceInUSDCents = await AIBillingService.rechargeIfBalanceIsLow(
        data.projectId,
      );
    } catch (err) {
      logger.error("Error during AI balance auto-recharge check:", {
        projectId: data.projectId?.toString(),
        userId: data.userId?.toString(),
      } as LogAttributes);
      logger.error(err, {
        projectId: data.projectId?.toString(),
        userId: data.userId?.toString(),
      } as LogAttributes);
    }

    // A recharge that failed leaves the balance unknown here: the row says.
    if (balanceInUSDCents === null || balanceInUSDCents <= 0) {
      await AiCreditsUsedUpOwnerNotice.notifyIfUsedUp({
        projectId: data.projectId,
      });
    }
  }

  /*
   * Would AI work in this project be billed to its AI credits? The same test
   * executeWithLogging applies to every call (shouldBill): billing is on and
   * the provider is the OneUptime-hosted (global) one with a per-token cost.
   * Takes the provider when the caller already resolved it; otherwise it is
   * the provider the project's own AI work uses.
   */
  @CaptureSpan()
  public async isProjectAiBilled(data: {
    projectId: ObjectID;
    llmProvider?: LlmProvider | null | undefined;
  }): Promise<boolean> {
    if (!IsBillingEnabled) {
      return false;
    }

    const llmProvider: LlmProvider | null =
      data.llmProvider !== undefined
        ? data.llmProvider
        : await LlmProviderService.getLLMProviderForProject(data.projectId);

    return Boolean(
      llmProvider &&
        llmProvider.isGlobalLlm === true &&
        (llmProvider.costPerMillionTokensInUSDCents || 0) > 0,
    );
  }

  /*
   * Where the project stands against its own daily AI limits (Project
   * Settings → AI Features → More settings) for one piece of AI work - a
   * ceiling over everything its AI does, above the incident and alert
   * limits. See Types/AI/ProjectAiDailyLimits.
   *
   * Costs nothing when the project has no limit: the limits come from the
   * row the caller already read when it hands it over (executeWithLogging
   * does), and today's usage is read only when a limit applies to the work -
   * from its running count in Valkey (getProjectUsageToday), which sums the
   * AI Logs at most once a minute. A spend limit applies only to work billed
   * to the project's AI credits - `isBilled` when the caller knows, else the
   * project's provider decides - so it never stops AI on the project's own
   * provider, and where AI is not billed there is none.
   *
   * Throws when it cannot read what it needs; getReachedProjectDailyLimit
   * is the non-throwing form.
   */
  @CaptureSpan()
  public async getProjectDailyLimitStatus(data: {
    projectId: ObjectID;
    // The project row with its two limit columns, when already read.
    project?: Project | null | undefined;
    // Whether this work is billed to the project's AI credits, when known.
    isBilled?: boolean | undefined;
    // The provider this work would use, when already resolved.
    llmProvider?: LlmProvider | null | undefined;
  }): Promise<ProjectAiDailyLimitStatus> {
    const now: Date = OneUptimeDate.getCurrentDate();

    const project: Project | null =
      data.project !== undefined
        ? data.project
        : await ProjectService.findOneById({
            id: data.projectId,
            select: {
              aiDailyTokenLimit: true,
              aiDailySpendLimitInUSD: true,
              // When each limit last stopped AI: the owners' notice reads it.
              aiDailyTokenLimitReachedAt: true,
              aiDailySpendLimitReachedAt: true,
            },
            props: { isRoot: true },
          });

    const limits: ProjectAiDailyLimitValues = ProjectAiDailyLimits.getLimits({
      project: project
        ? {
            aiDailyTokenLimit: project.aiDailyTokenLimit,
            aiDailySpendLimitInUSD: project.aiDailySpendLimitInUSD,
          }
        : null,
      isBillingEnabled: IsBillingEnabled,
    });

    const status: ProjectAiDailyLimitStatus = {
      ...limits,
      reachedLimit: null,
      usage: { usedTokensToday: 0, spentTodayInUSDCents: 0 },
      isSpendCounted: false,
      resetsAt: ProjectAiDailyLimits.getNextReset(now),
    };

    if (!ProjectAiDailyLimits.hasLimit(limits)) {
      return status;
    }

    status.isSpendCounted =
      limits.spendLimitInUSD !== null &&
      (data.isBilled !== undefined
        ? data.isBilled
        : await this.isProjectAiBilled({
            projectId: data.projectId,
            llmProvider: data.llmProvider,
          }));

    // A spend limit alone does not apply to work that is not billed.
    if (limits.tokenLimit === null && !status.isSpendCounted) {
      return status;
    }

    const used: { totalTokens: number; billedCostInUSDCents: number } =
      await this.getProjectUsageToday({ projectId: data.projectId, now });

    status.usage = {
      usedTokensToday: used.totalTokens,
      spentTodayInUSDCents: used.billedCostInUSDCents,
    };

    status.reachedLimit = ProjectAiDailyLimits.getReachedLimit({
      limits,
      usage: status.usage,
      isSpendCounted: status.isSpendCounted,
    });

    if (status.reachedLimit && project) {
      status.lastReachedAt =
        project[PROJECT_AI_DAILY_LIMIT_REACHED_AT_COLUMNS[status.reachedLimit]];
    }

    return status;
  }

  /*
   * The project's AI usage today - every call's tokens, and the cents billed
   * for them - for its daily limits: the running count in Valkey
   * (AiDailyUsageCounter, #12384), which every completed call adds to and
   * which sums the AI Logs only to be built, and again at most once a
   * minute. Without Valkey, the AI Logs' sum, as every check read it before.
   */
  private async getProjectUsageToday(data: {
    projectId: ObjectID;
    now: Date;
  }): Promise<{ totalTokens: number; billedCostInUSDCents: number }> {
    const since: Date = ProjectAiDailyLimits.getDayStart(data.now);

    const counted: {
      totalTokens: number;
      billedCostInUSDCents: number;
    } | null = await AiDailyUsageCounter.readProjectDay({
      projectId: data.projectId,
      now: data.now,
      sumAiLogs: (): Promise<AiDayUsage> => {
        return LlmLogService.getProjectUsageByModelSince({
          projectId: data.projectId,
          since,
        });
      },
    });

    if (counted) {
      return counted;
    }

    return await LlmLogService.getProjectUsageSince({
      projectId: data.projectId,
      since,
    });
  }

  /*
   * A project's own daily AI limit stopped some AI work: tell its owners,
   * the first time it does on a UTC day (ProjectAiDailyLimitOwnerNotice -
   * once a day for each limit, whichever server, refusal or skip comes
   * first). Never throws and never delays the work's own outcome beyond the
   * one email of the day.
   */
  private async tellOwnersDailyLimitReached(
    projectId: ObjectID,
    status: ProjectAiDailyLimitStatus,
  ): Promise<void> {
    try {
      await ProjectAiDailyLimitOwnerNotice.notifyIfFirstToday({
        projectId,
        status,
        lastReachedAt: status.lastReachedAt,
      });
    } catch (error) {
      logger.error(
        `AI: could not tell the owners of project ${projectId.toString()} that a daily AI limit was reached: ${error}`,
      );
    }
  }

  /*
   * The project's own daily AI limit that stops new AI work now, or null.
   *
   * For the places that decide whether to START AI work - the investigation
   * gate and queue, the postmortem draft, on-resolve grading, the Slack and
   * Microsoft Teams questions - so that work is skipped, or refused in one
   * clear message, instead of failing on its first model call. It fails
   * OPEN: limits that cannot be read never stop anything here, because the
   * model call itself (executeWithLogging) still enforces them. A limit it
   * finds reached tells the project's owners, the first time that day.
   */
  @CaptureSpan()
  public async getReachedProjectDailyLimit(data: {
    projectId: ObjectID;
    project?: Project | null | undefined;
    llmProvider?: LlmProvider | null | undefined;
  }): Promise<ProjectAiDailyLimitStatus | null> {
    let status: ProjectAiDailyLimitStatus;

    try {
      status = await this.getProjectDailyLimitStatus(data);
    } catch (error) {
      logger.error(
        `AI: could not check the daily AI limits of project ${data.projectId.toString()}; not stopping on them: ${error}`,
      );
      return null;
    }

    if (!status.reachedLimit) {
      return null;
    }

    await this.tellOwnersDailyLimitReached(data.projectId, status);

    return status;
  }

  /*
   * What the project's AI has used today, against its own daily limits, for
   * the AI Features page to show (POST /ai/daily-usage). Usage is counted
   * whether or not a limit is set - it is what someone choosing a limit
   * needs to know - and spend only where AI is billed.
   */
  @CaptureSpan()
  public async getProjectDailyUsage(projectId: ObjectID): Promise<{
    limits: ProjectAiDailyLimitValues;
    usage: ProjectAiDailyUsage;
    reachedLimit: ProjectAiDailyLimit | null;
    dayStartedAt: Date;
    resetsAt: Date;
  }> {
    const now: Date = OneUptimeDate.getCurrentDate();
    const dayStartedAt: Date = ProjectAiDailyLimits.getDayStart(now);

    const [project, used]: [
      Project | null,
      { totalTokens: number; billedCostInUSDCents: number },
    ] = await Promise.all([
      ProjectService.findOneById({
        id: projectId,
        select: {
          aiDailyTokenLimit: true,
          aiDailySpendLimitInUSD: true,
        },
        props: { isRoot: true },
      }),
      LlmLogService.getProjectUsageSince({
        projectId,
        since: dayStartedAt,
      }),
    ]);

    const limits: ProjectAiDailyLimitValues = ProjectAiDailyLimits.getLimits({
      project: project
        ? {
            aiDailyTokenLimit: project.aiDailyTokenLimit,
            aiDailySpendLimitInUSD: project.aiDailySpendLimitInUSD,
          }
        : null,
      isBillingEnabled: IsBillingEnabled,
    });

    const usage: ProjectAiDailyUsage = {
      usedTokensToday: used.totalTokens,
      spentTodayInUSDCents: IsBillingEnabled ? used.billedCostInUSDCents : 0,
    };

    return {
      limits,
      usage,
      /*
       * Spend that reached its limit stops every billed call, so it is
       * shown as reached whatever provider the next call would use.
       */
      reachedLimit: ProjectAiDailyLimits.getReachedLimit({
        limits,
        usage,
        isSpendCounted: true,
      }),
      dayStartedAt,
      resetsAt: ProjectAiDailyLimits.getNextReset(now),
    };
  }

  /*
   * G4 daily budget: has this project consumed the selected subject lane's
   * daily autonomous-token allowance (UTC day)? Counts only that lane's
   * AUTONOMOUS_AI_FEATURES tokens, so chat usage neither eats the autonomous
   * budget nor is blocked by it.
   */
  @CaptureSpan()
  public async getAutonomousDailyBudgetStatus(
    projectId: ObjectID,
    subject?: {
      incidentId?: ObjectID | undefined;
      alertId?: ObjectID | undefined;
    },
  ): Promise<AutonomousBudgetStatus> {
    this.assertSingleSubject(subject);

    // Subjectless autonomous work has no daily token limit.
    if (!subject?.incidentId && !subject?.alertId) {
      return { exhausted: false, limitInTokens: null, usedTokensToday: 0 };
    }

    const project: Project | null = await ProjectService.findOneById({
      id: projectId,
      select: {
        incidentAiDailyAutonomousTokenLimit: true,
        alertAiDailyAutonomousTokenLimit: true,
      },
      props: { isRoot: true },
    });

    const limitInTokens: number | null = subject?.incidentId
      ? project?.incidentAiDailyAutonomousTokenLimit ?? null
      : project?.alertAiDailyAutonomousTokenLimit ?? null;

    if (limitInTokens === null) {
      return { exhausted: false, limitInTokens: null, usedTokensToday: 0 };
    }

    /*
     * A limit of 0 (or negative) pauses autonomous runs entirely — the safe
     * reading of "0 tokens allowed", and doubles as a spend kill-switch.
     */
    if (limitInTokens <= 0) {
      return { exhausted: true, limitInTokens, usedTokensToday: 0 };
    }

    const now: Date = OneUptimeDate.getCurrentDate();
    const laneQuery: TokensUsedQuery = {
      projectId,
      since: OneUptimeDate.getStartOfDay(now, "UTC"),
      features: AUTONOMOUS_AI_FEATURES,
      incidentId: subject?.incidentId,
      alertId: subject?.alertId,
      legacyIncidentFeatures: LEGACY_INCIDENT_LANE_FEATURES,
      legacyAlertFeatures: LEGACY_ALERT_LANE_FEATURES,
    };

    /*
     * The lane's running count in Valkey (AiDailyUsageCounter, #12384),
     * which sums the lane's AI Logs at most once a minute; without Valkey,
     * that sum, as every check read it before.
     */
    const counted: number | null = await AiDailyUsageCounter.readLaneDay({
      projectId,
      lane: subject?.incidentId
        ? AiDailyUsageLane.Incident
        : AiDailyUsageLane.Alert,
      now,
      sumAiLogs: (): Promise<Array<AiTokenUsageSum>> => {
        return LlmLogService.getTokensUsedByModelSince(laneQuery);
      },
    });

    const usedTokensToday: number =
      counted ?? (await LlmLogService.getTotalTokensUsedSince(laneQuery));

    return {
      exhausted: usedTokensToday >= limitInTokens,
      limitInTokens,
      usedTokensToday,
    };
  }

  /*
   * Recorded whatever OneUptime's trace sampling keeps (TraceSampling): this
   * call's span is OneUptime AI's call in its own AI / LLM observability,
   * and the AI usage figures and cost budgets add those spans up.
   */
  @CaptureSpan({ alwaysRecord: true })
  public async executeWithLogging(
    request: AILogRequest,
  ): Promise<AILogResponse> {
    this.assertSingleSubject(request);

    /*
     * ===================== The enableAi kill switch =======================
     *
     * Every AI call in this codebase — user-triggered, autonomous, chat-ops,
     * runbook step, agent loop — comes through here. That makes this the only
     * place the project toggle can be enforced ONCE and be true for callers
     * that do not exist yet. Enforcing it at entry points instead is what
     * this method used to rely on, and it leaked exactly the way per-site
     * admission control always leaks: five endpoints were gated and nine
     * other call sites were not, so a project with AI switched off could
     * still be made to spend provider tokens through any of them.
     *
     * There is deliberately NO per-request opt-out. A `skipAICheck` flag
     * would re-open the hole with a one-word diff, and the caller most likely
     * to reach for it is the one that has not thought about the switch. A
     * lane that must not throw — fire-and-forget autonomous work — asks
     * isProjectAIEnabled() first and skips silently; a lane that owes the
     * user a readable refusal (Slack, Teams) checks first and posts one. Both
     * are about DELIVERY, and both still land here if they forget.
     *
     * The row is read once and carried to the balance check and the
     * project's daily limits below, so on the billing path this costs no
     * extra query. Off the billing path it adds a single primary-key read
     * per LLM call — set against a provider round trip measured in seconds,
     * and against the alternative of billing a project that told us not to.
     */
    const project: Project | null = await ProjectService.findOneById({
      id: request.projectId,
      select: {
        enableAi: true,
        aiCurrentBalanceInUSDCents: true,
        /*
         * Auto Recharge, which refills used-up credits before the call, and
         * whether the owners were told they ran out - so a refusal tells
         * them at no cost.
         */
        enableAutoRechargeAiBalance: true,
        autoAiRechargeByBalanceInUSD: true,
        autoRechargeAiWhenCurrentBalanceFallsInUSD: true,
        lowAiBalanceNotificationSentToOwners: true,
        // The project's own daily AI limits, checked below on this same row.
        aiDailyTokenLimit: true,
        aiDailySpendLimitInUSD: true,
        // When each last stopped AI, so a refusal tells the owners at no cost.
        aiDailyTokenLimitReachedAt: true,
        aiDailySpendLimitReachedAt: true,
      },
      props: { isRoot: true },
    });

    this.assertProjectAIEnabledOnRow(project);

    const startTime: Date = new Date();

    // Get LLM provider for the project (honoring an explicit per-chat choice).
    const llmProvider: LlmProvider | null =
      await LlmProviderService.getProviderForChat({
        projectId: request.projectId,
        llmProviderId: request.llmProviderId,
      });

    if (!llmProvider) {
      throw new BadDataException(
        "No LLM provider configured for this project. Please configure an LLM provider in Project Settings > AI > LLM Providers.",
      );
    }

    if (!llmProvider.llmType) {
      throw new BadDataException(
        "LLM provider type is not configured properly.",
      );
    }

    // The provider's fast model, for a short call that asks for it (#12383).
    const modelName: string | undefined = getModelNameForCall({
      provider: llmProvider,
      useFastModel: request.useFastModel,
    });

    // And its price, when the provider sets one for it (#12611).
    const costPerMillionTokensInUSDCents: number =
      getCostPerMillionTokensForCall({
        provider: llmProvider,
        useFastModel: request.useFastModel,
      });

    /*
     * What the model reads (issue #4587). An image embedded in a prompt - a
     * synthetic monitor's screenshot in an incident's description is
     * hundreds of kilobytes of base64 - is billed as text the model cannot
     * read, on every call that carries it. Builders put record text in
     * through PromptText.field already; this catches whatever else reaches
     * a model - a template, a workflow's input, a pasted message, a tool's
     * output - so no caller, now or later, can send one. The caller's own
     * messages are left as they are.
     */
    const messages: Array<LLMMessage> = request.keepEmbeddedData
      ? request.messages
      : PromptText.omitEmbeddedDataFromMessages(request.messages).messages;

    // Create log entry (will be updated after completion)
    const logEntry: LlmLog = new LlmLog();
    logEntry.projectId = request.projectId;
    logEntry.isGlobalProvider = llmProvider.isGlobalLlm || false;
    logEntry.feature = request.feature;

    const storeContentPreviews: boolean =
      request.storeContentPreviews !== false;

    logEntry.requestPrompt = storeContentPreviews
      ? messages
          .map((m: LLMMessage) => {
            return m.content;
          })
          .join("\n")
          .substring(0, 5000) // Store first 5000 chars
      : LLM_LOG_PREVIEW_NOT_KEPT;
    logEntry.requestStartedAt = startTime;

    // Set optional fields only if they have values
    if (llmProvider.id) {
      logEntry.llmProviderId = llmProvider.id;
    }
    if (llmProvider.name) {
      logEntry.llmProviderName = llmProvider.name;
    }
    if (llmProvider.llmType) {
      logEntry.llmType = llmProvider.llmType;
    }
    if (modelName) {
      logEntry.modelName = modelName;
    }
    if (request.userId) {
      logEntry.userId = request.userId;
    }
    if (request.incidentId) {
      logEntry.incidentId = request.incidentId;
    }
    if (request.alertId) {
      logEntry.alertId = request.alertId;
    }
    if (request.scheduledMaintenanceId) {
      logEntry.scheduledMaintenanceId = request.scheduledMaintenanceId;
    }
    if (request.aiRunId) {
      logEntry.aiRunId = request.aiRunId;
    }

    /*
     * Check if billing should apply. Only bill for the global (OneUptime-hosted)
     * provider, and only when the call actually has a per-token cost: the
     * provider's, or its fast model's on a call that runs on it. A free call
     * (a price of 0, the default) consumes no balance, so it must not
     * require or block on one either — otherwise a $0 provider would still
     * be refused as out of AI credits.
     */
    const shouldBill: boolean =
      IsBillingEnabled &&
      (llmProvider.isGlobalLlm || false) &&
      costPerMillionTokensInUSDCents > 0;

    /*
     * Check balance if billing enabled and using global provider. The row was
     * already read for the kill switch above and is non-null past that gate,
     * so this reuses it rather than issuing a second read of the same row.
     *
     * Credits that are used up are recharged first when Auto Recharge is on,
     * and the call runs on what it adds. Auto Recharge used to run only
     * after a call it had paid for - and no call can run on used-up credits,
     * so it never came, and every call was refused. The recharge takes the
     * same lock as every other one, so calls arriving together charge the
     * card once (AIBillingService.rechargeIfBalanceIsLow).
     *
     * A call that still cannot be paid for is refused - said to whoever
     * asked, most of whom cannot add credits, so the refusal names who can,
     * and where (Utils/Project/ProjectBalance), and the AI Logs row says the
     * same - and the owners hear of it, once each time the credits run out.
     */
    if (shouldBill && (project!.aiCurrentBalanceInUSDCents || 0) <= 0) {
      const isAutoRechargeOn: boolean =
        AIBillingService.getAutoRechargeSettings(project!).isSetUp;

      const balanceInUSDCents: number = isAutoRechargeOn
        ? await this.rechargeUsedUpAiCredits({
            projectId: request.projectId,
            balanceInUSDCents: project!.aiCurrentBalanceInUSDCents || 0,
          })
        : project!.aiCurrentBalanceInUSDCents || 0;

      if (balanceInUSDCents <= 0) {
        logEntry.status = LlmLogStatus.InsufficientBalance;
        logEntry.statusMessage = PROJECT_AI_CREDITS_USED_UP_MESSAGE;
        logEntry.requestCompletedAt = new Date();
        logEntry.durationMs = new Date().getTime() - startTime.getTime();

        await LlmLogService.create({
          data: logEntry,
          props: { isRoot: true },
        });

        await this.tellOwnersAiCreditsUsedUp({
          projectId: request.projectId,
          isAutoRechargeOn,
          alreadyTold: project!.lowAiBalanceNotificationSentToOwners,
        });

        this.recordGenAiMetrics({
          provider: String(llmProvider.llmType),
          model: modelName,
          outcome: "insufficient_balance",
          durationMs: logEntry.durationMs || 0,
        });

        throw new BadDataException(PROJECT_AI_CREDITS_USED_UP_MESSAGE);
      }
    }

    /*
     * The project's own daily AI limits (Project Settings → AI → AI
     * Features → More settings): a ceiling over EVERY call, Ask AI and every other
     * interactive feature included, not only autonomous work - it is what
     * the project's owners chose to let AI use in a day. The token limit
     * counts every call; the spend limit only calls billed to the project's
     * AI credits, which this one is exactly when shouldBill. Checked before
     * the call, so the call that crosses a limit finishes and nothing starts
     * after it, until midnight UTC. No limit set costs no query: the limits
     * are on the row read above. With one, the day's usage is a running count
     * in Valkey that every completed call adds to (below), not a sum of the
     * AI Logs. Logged like the balance refusal, so the AI Logs show every
     * refused call and why.
     */
    const projectDailyLimit: ProjectAiDailyLimitStatus =
      await this.getProjectDailyLimitStatus({
        projectId: request.projectId,
        project,
        isBilled: shouldBill,
      });

    if (projectDailyLimit.reachedLimit) {
      const limitMessage: string =
        getProjectDailyLimitMessage(projectDailyLimit);

      logEntry.status = LlmLogStatus.BudgetExceeded;
      logEntry.statusMessage = limitMessage.substring(0, 490);
      logEntry.requestCompletedAt = new Date();
      logEntry.durationMs = new Date().getTime() - startTime.getTime();

      await LlmLogService.create({
        data: logEntry,
        props: { isRoot: true },
      });

      // The first refusal of the day tells the project's owners.
      await this.tellOwnersDailyLimitReached(
        request.projectId,
        projectDailyLimit,
      );

      this.recordGenAiMetrics({
        provider: String(llmProvider.llmType),
        model: modelName,
        outcome: "budget_exceeded",
        durationMs: logEntry.durationMs || 0,
      });

      throw new BadDataException(limitMessage);
    }

    /*
     * G4 daily budget enforcement — autonomous features only, mirroring the
     * InsufficientBalance path above. Autonomous runs fail closed on budget
     * (G9); interactive features are never blocked here. A run that crosses
     * the limit mid-flight errors on its next LLM call, which marks the AIRun
     * Error with this message — visible in the investigation panel.
     *
     * The message names the record's own setting - the Daily Incident (or
     * Alert) AI Token Limit, under its AI settings' More settings - and
     * tells a limit of 0, which pauses the work until someone raises it,
     * from a limit used up today, which lifts at midnight UTC (#7157,
     * Types/AI/RecordAiTokenLimit). The run's failure is read back from
     * these words (AIRunAttempt, AIInvestigationEngine).
     */
    if (AUTONOMOUS_AI_FEATURES.includes(request.feature)) {
      const budget: AutonomousBudgetStatus =
        await this.getAutonomousDailyBudgetStatus(request.projectId, {
          incidentId: request.incidentId,
          alertId: request.alertId,
        });

      if (budget.exhausted) {
        const budgetMessage: string = getRecordAiTokenLimitRunError(
          request.incidentId ? "incident" : "alert",
          {
            limitInTokens: budget.limitInTokens,
            usedTokensToday: budget.usedTokensToday,
          },
        );

        logEntry.status = LlmLogStatus.BudgetExceeded;
        logEntry.statusMessage = budgetMessage.substring(0, 490);
        logEntry.requestCompletedAt = new Date();
        logEntry.durationMs = new Date().getTime() - startTime.getTime();

        await LlmLogService.create({
          data: logEntry,
          props: { isRoot: true },
        });

        this.recordGenAiMetrics({
          provider: String(llmProvider.llmType),
          model: modelName,
          outcome: "budget_exceeded",
          durationMs: logEntry.durationMs || 0,
        });

        throw new BadDataException(budgetMessage);
      }
    }

    try {
      // Build LLM config
      const llmConfig: LLMProviderConfig = {
        llmType: llmProvider.llmType,
      };

      if (llmProvider.apiKey) {
        llmConfig.apiKey = llmProvider.apiKey;
      }

      if (llmProvider.baseUrl) {
        llmConfig.baseUrl = llmProvider.baseUrl.toString();
      }

      if (modelName) {
        llmConfig.modelName = modelName;
      }

      // How long a slow or self-hosted model is given to answer.
      if (llmProvider.requestTimeoutInSeconds) {
        llmConfig.requestTimeoutInSeconds = llmProvider.requestTimeoutInSeconds;
      }

      /*
       * Lets an operator-configured provider reach a private address, such as
       * the Helm chart's in-cluster vLLM, where project-owned providers are
       * refused one.
       */
      if (LlmProviderService.isUnownedGlobalProvider(llmProvider)) {
        llmConfig.isGlobalProvider = true;
      }

      const temperature: number = request.temperature ?? 0.7;

      /*
       * Mark this call's span as an AI call in OneUptime's own telemetry, so
       * OneUptime's AI shows in OneUptime's AI / LLM observability (see
       * LLMCallTelemetry): which model, for which feature and conversation,
       * and - when the operator turned recording on - what was sent. Set
       * before the call, so a call that fails shows too.
       */
      const recordContent: boolean =
        request.recordContentInTelemetry !== false &&
        LLMCallTelemetry.isContentRecordingOn();

      this.setLlmSpanAttributes(() => {
        return LLMCallTelemetry.getRequestAttributes({
          llmType: llmConfig.llmType,
          modelName: llmConfig.modelName,
          feature: request.feature,
          conversationId: (
            request.conversationId || request.aiRunId
          )?.toString(),
          maxTokens: request.maxTokens,
          temperature: temperature,
          messages: messages,
          recordContent: recordContent,
        });
      });

      // Execute LLM call
      const response: LLMCompletionResponse = await LLMService.getCompletion({
        llmProviderConfig: llmConfig,
        messages: messages,
        temperature: temperature,
        maxTokens: request.maxTokens,
        tools: request.tools,
        requestTimeoutInMs: request.requestTimeoutInMs,
        requestRetries: request.requestRetries,
        protectRequestParameters: request.protectRequestParameters,
        includeProviderErrorDetails: request.storeErrorDetails !== false,
        /*
         * One prompt cache per project and kind of AI work, on OpenAI
         * (LLMPromptCacheKey): no project's prompts share a cache with
         * another's, and the calls that send the same prompt read it back.
         */
        promptCacheKey: LLMPromptCacheKey.build({
          projectId: request.projectId,
          feature: request.feature,
        }),
        ...(llmProvider.additionalParams
          ? { additionalParams: llmProvider.additionalParams }
          : {}),
      });

      const endTime: Date = new Date();

      // Update log with success info
      logEntry.status = LlmLogStatus.Success;

      /*
       * The model the call asked for, which a blank Model Name leaves to the
       * server: an OpenAI-compatible server's first listed model can be a
       * path longer than the column, which would refuse the whole log.
       */
      if (response.modelName) {
        logEntry.modelName = response.modelName.substring(
          0,
          ColumnLength.ShortText,
        );
      }

      logEntry.totalTokens = response.usage?.totalTokens || 0;
      logEntry.completionTokens = response.usage?.completionTokens || 0;
      logEntry.cachedInputTokens = response.usage?.cachedInputTokens || 0;
      logEntry.cacheCreationTokens = response.usage?.cacheCreationTokens || 0;
      /*
       * The answer, never the model's reasoning (LLMService.toAnswer leaves
       * it out of content): the log shows what the feature was given, which
       * a long reasoning would push out of the preview; the reasoning is
       * scratch work that can repeat whatever the prompt held, and every
       * member of the project reads AI Logs; and its tokens are still in
       * completionTokens, as the provider counted them. A provider's raw
       * answer, reasoning and all, is what Test LLM Provider shows.
       */
      logEntry.responsePreview = storeContentPreviews
        ? response.content.substring(0, 2000) // Store first 2000 chars
        : LLM_LOG_PREVIEW_NOT_KEPT;
      logEntry.requestCompletedAt = endTime;
      logEntry.durationMs = endTime.getTime() - startTime.getTime();

      /*
       * Calculate and apply costs if using global provider with billing
       * enabled. A call is charged for its tokens as OneUptime counts them
       * (AiTokenCount): a token the provider served from its prompt cache,
       * or wrote to it, is charged what the model charges for it next to a
       * fresh one - a tenth for a read on most current models.
       */
      if (shouldBill && response.usage) {
        const totalCost: number = Math.ceil(
          (AiTokenCount.count({
            ...response.usage,
            modelName: logEntry.modelName,
          }) /
            1_000_000) *
            costPerMillionTokensInUSDCents,
        );

        logEntry.costInUSDCents = totalCost;
        // The price it was charged at, so the row says which (#12611).
        logEntry.costPerMillionTokensInUSDCents =
          costPerMillionTokensInUSDCents;
        logEntry.wasBilled = true;

        // Deduct from project balance
        if (totalCost > 0) {
          /*
           * Atomic decrement — concurrent LLM calls within and across chat
           * turns must not lose each other's deductions (a read-modify-write
           * here silently forgave overlapping spend).
           */
          await ProjectService.deductAiBalanceInUSDCents({
            projectId: request.projectId,
            amountInUSDCents: totalCost,
          });

          /*
           * Top the credits up if Auto Recharge says so, and tell the owners
           * if this call spent the last of them (async, don't wait).
           */
          this.afterBilledCall({
            projectId: request.projectId,
            userId: request.userId,
          }).catch((err: Error) => {
            logger.error(err, {
              projectId: request.projectId?.toString(),
            } as LogAttributes);
          });
        }
      }

      /*
       * What the model answered, on the same span: tokens, cost, why it
       * stopped, and - when recording is on - the answer itself.
       */
      this.setLlmSpanAttributes(() => {
        return LLMCallTelemetry.getResponseAttributes({
          modelName: response.modelName || llmConfig.modelName,
          response: response,
          usage: response.usage,
          costInUSDCents: logEntry.costInUSDCents,
          recordContent: recordContent,
        });
      });

      /*
       * Count the call in today's usage before its AI Log is written
       * (AiDailyUsageCounter, #12384): the next check of the project's
       * daily limits, on any server, counts it without summing the AI Logs.
       * Never throws.
       */
      await AiDailyUsageCounter.recordCall({
        projectId: request.projectId,
        now: OneUptimeDate.getCurrentDate(),
        modelName: logEntry.modelName,
        totalTokens: logEntry.totalTokens || 0,
        cachedInputTokens: logEntry.cachedInputTokens || 0,
        cacheCreationTokens: logEntry.cacheCreationTokens || 0,
        billedCostInUSDCents: logEntry.wasBilled
          ? logEntry.costInUSDCents || 0
          : 0,
        lanes: getDailyUsageLanes(request),
      });

      // Save log entry
      const savedLog: LlmLog = await LlmLogService.create({
        data: logEntry,
        props: { isRoot: true },
      });

      this.recordGenAiMetrics({
        provider: String(llmConfig.llmType),
        model: response.modelName || llmConfig.modelName,
        outcome: "success",
        durationMs: logEntry.durationMs || 0,
        usage: response.usage,
      });

      return {
        content: response.content,
        toolCalls: response.toolCalls,
        stopReason: response.stopReason,
        ...(response.reasoning ? { reasoning: response.reasoning } : {}),
        llmLog: savedLog,
      };
    } catch (error) {
      /*
       * Keep no provider error details when the caller asked not to; for all
       * other callers, keep only a safe first line with no quoted text so a
       * provider echoing the prompt never lands in LlmLog, which every member
       * of the project can read (#10457).
       */
      const errorMessage: string =
        request.storeErrorDetails === false
          ? LLM_LOG_PROVIDER_ERROR_WITHOUT_DETAILS
          : LLMService.formatProviderErrorForLog(
              error,
              LLM_LOG_PROVIDER_ERROR_WITHOUT_DETAILS,
            );

      /*
       * Log the error without persisting private provider details when asked.
       *
       * statusMessage is varchar(500) (ColumnLength.LongText), and
       * DatabaseService rejects an over-length value BEFORE any SQL runs — so
       * an untruncated provider error does not just fail to be logged, its
       * BadDataException about column length replaces the real failure on the
       * way out and the operator never learns what the provider said. Provider
       * errors are routinely longer than 500 characters (an echoed request
       * body, an HTML error page). Truncate the same way the budget path
       * above does.
       */
      logEntry.status = LlmLogStatus.Error;
      logEntry.statusMessage = errorMessage.substring(0, 490);
      logEntry.requestCompletedAt = new Date();
      logEntry.durationMs = new Date().getTime() - startTime.getTime();

      // The AI call failed: say so on its span, without the provider's words.
      this.setLlmSpanAttributes(() => {
        return LLMCallTelemetry.getFailureAttributes(error);
      });

      this.recordGenAiMetrics({
        provider: String(llmProvider.llmType),
        model: modelName,
        outcome: "error",
        durationMs: logEntry.durationMs || 0,
      });

      await LlmLogService.create({
        data: logEntry,
        props: { isRoot: true },
      });

      if (request.storeErrorDetails === false) {
        throw new BadDataException(errorMessage);
      }

      throw error;
    }
  }

  private recordGenAiMetrics(data: {
    provider: string;
    model?: string | undefined;
    outcome: "success" | "error" | "budget_exceeded" | "insufficient_balance";
    durationMs: number;
    usage?:
      | {
          promptTokens?: number | undefined;
          completionTokens?: number | undefined;
          totalTokens?: number | undefined;
          cachedInputTokens?: number | undefined;
          cacheCreationTokens?: number | undefined;
        }
      | undefined;
  }): void {
    try {
      if (
        typeof Telemetry.isMetricsEnabled !== "function" ||
        !Telemetry.isMetricsEnabled()
      ) {
        return;
      }

      const rawModel: string = (data.model || "unknown").trim() || "unknown";
      const model: string =
        rawModel.length > 64 ? rawModel.slice(0, 64) : rawModel;
      const baseAttrs: Record<string, string> = {
        "gen_ai.provider.name": data.provider || "unknown",
        "gen_ai.request.model": model,
        "gen_ai.operation.name": "chat",
        outcome: data.outcome,
      };

      if (typeof AppMetrics.getGenAiOperationCounter === "function") {
        AppMetrics.getGenAiOperationCounter().add(1, baseAttrs);
      }

      if (
        (data.outcome === "success" || data.outcome === "error") &&
        typeof AppMetrics.getGenAiOperationDuration === "function"
      ) {
        AppMetrics.getGenAiOperationDuration().record(
          Math.max(0, data.durationMs),
          baseAttrs,
        );
      }

      if (
        data.usage &&
        typeof AppMetrics.getGenAiTokenUsageCounter === "function"
      ) {
        const tokenCounter: ReturnType<
          typeof AppMetrics.getGenAiTokenUsageCounter
        > = AppMetrics.getGenAiTokenUsageCounter();
        const tokenBase: Record<string, string> = {
          "gen_ai.provider.name": data.provider || "unknown",
          "gen_ai.request.model": model,
        };

        const inputTokens: number =
          data.usage.promptTokens ??
          Math.max(
            0,
            (data.usage.totalTokens || 0) - (data.usage.completionTokens || 0),
          );
        const outputTokens: number = data.usage.completionTokens || 0;
        const cacheReadTokens: number = data.usage.cachedInputTokens || 0;
        const cacheCreationTokens: number = data.usage.cacheCreationTokens || 0;

        if (inputTokens > 0) {
          tokenCounter.add(inputTokens, {
            ...tokenBase,
            "gen_ai.token.type": "input",
          });
        }
        if (outputTokens > 0) {
          tokenCounter.add(outputTokens, {
            ...tokenBase,
            "gen_ai.token.type": "output",
          });
        }
        if (cacheReadTokens > 0) {
          tokenCounter.add(cacheReadTokens, {
            ...tokenBase,
            "gen_ai.token.type": "cache_read",
          });
        }
        if (cacheCreationTokens > 0) {
          tokenCounter.add(cacheCreationTokens, {
            ...tokenBase,
            "gen_ai.token.type": "cache_creation",
          });
        }
      }
    } catch {
      // Metrics must never fail LLM calls.
    }
  }

  private assertSingleSubject(subject?: {
    incidentId?: ObjectID | undefined;
    alertId?: ObjectID | undefined;
  }): void {
    if (subject?.incidentId && subject.alertId) {
      throw new BadDataException(
        "An AI request cannot belong to both an incident and an alert.",
      );
    }
  }

  /*
   * Set gen_ai.* attributes (OpenTelemetry GenAI semantic conventions) on
   * this call's span - the one @CaptureSpan() opened for executeWithLogging -
   * so LlmSpanUtil recognizes the call as a first-class LLM span. Without a
   * span exporter @CaptureSpan opens no span, and the active one is a
   * caller's that goes nowhere: nothing is built then, prompts included.
   * Never fails the call.
   */
  private setLlmSpanAttributes(getAttributes: () => Attributes): void {
    try {
      if (!Telemetry.isSpanExportEnabled()) {
        return;
      }

      const span: Span | undefined = trace.getActiveSpan();

      if (!span || !span.isRecording()) {
        return;
      }

      span.setAttributes(getAttributes());
    } catch {
      // Telemetry must never fail the LLM call.
    }
  }
}

export default new Service();
