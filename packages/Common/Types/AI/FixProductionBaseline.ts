import { IncidentAlertAiSubjectKind } from "./IncidentAlertAiLogs";
import FixProductionCheck from "./FixProductionCheck";
import FixProductionStatus from "./FixProductionStatus";
import { FixReproductionEvidence } from "./FixReproductionStatus";

/*
 * What a merged fix's production check measured before the fix
 * (AIAgentTaskPullRequest.productionBaseline), for the checks that compare
 * the deployed fix with the time before its merge (FixProductionCheck).
 *
 * It is measured once, on the fix's first check after it merges, and kept:
 * span and log retention is short, so by the time a deploy ships the fix
 * the week before the merge may be gone - and a verdict measured against
 * the same numbers on every check is one that cannot drift. An exception
 * fix keeps none: its occurrences are counted as before.
 *
 * Exactly one section is set, matching the row's productionCheck. It holds
 * span names, attribute keys and log bodies, so it is server-only, like
 * AIRun.taskContext. These shapes are a wire contract - do not rename
 * fields.
 */

// Performance: the operation the fix names, and how slow it was.
export interface PerformanceFixBaseline {
  // The service whose spans are measured, and whose deploys ship the fix.
  serviceId: string;
  /*
   * The span name measured - the operation a latency insight named, or the
   * one a trace's finding slowed. Absent, every span of the service is (an
   * insight about the whole service).
   */
  spanName?: string | undefined;
  // The latency insight that opened the fix, resolved or reopened with it.
  insightId?: string | undefined;
  // The spans in the window, and their p99 in milliseconds.
  spanCount: number;
  p99Ms: number;
  // ISO-8601: the window measured, the week before the merge.
  from: string;
  to: string;
}

// Recurrence: the monitors that raised the incident or alert, and how often.
export interface RecurrenceFixBaseline {
  // Recurrences are counted of the investigated subject's kind.
  subjectKind: IncidentAlertAiSubjectKind;
  monitorIds: Array<string>;
  // The incidents (or alerts) those monitors raised in the window.
  count: number;
  // ISO-8601: the window counted, before the merge.
  from: string;
  to: string;
  /*
   * ISO-8601: the last check that found one of their incidents (or alerts)
   * open after the deploy. A monitor raises no other while one is open, so
   * the deployed fix's quiet time counts from then.
   */
  openSeenAt?: string | undefined;
}

// The telemetry a telemetry improvement adds to.
export enum TelemetryFixSignal {
  Spans = "Spans",
  Logs = "Logs",
}

// Telemetry: what the fix adds that was not there before.
export interface TelemetryFixBaseline {
  /*
   * The service whose telemetry is read. Absent, the whole project's is (an
   * instrumentation fix of an incident names no service).
   */
  serviceId?: string | undefined;
  // Spans for tracing, logs for logging, both for instrumentation.
  signals: Array<TelemetryFixSignal>;
  /*
   * The text the fix's changes add - quoted on the lines its pull request
   * adds - that no span or log carried in the window as a span's name, an
   * attribute's key or a log's body: what arrives once the fix runs.
   */
  candidates: Array<string>;
  // The spans and logs the service (or the project) sent in the window.
  spanCount: number;
  logCount: number;
  // The originating telemetry insight (e.g. TraceMissingTracing), resolved or reopened with the fix.
  insightId?: string | undefined;
  // ISO-8601: the window read, the week before the merge.
  from: string;
  to: string;
}

/*
 * TelemetryLeak (#10368): one place a Data Security telemetry issue found
 * its data, as the fix's first check read it.
 */
export interface TelemetryLeakFixPlace {
  // The DataStoreFinding.
  findingId: string;
  dataTypeId: string;
  // Where it sits: body, attributes.user.email, events.login.token.
  location: string;
  // The enabled scrub rules that hid it at ingest when the fix merged.
  scrubRuleIds: Array<string>;
  // ISO-8601: when the scan last saw it.
  lastSeenAt?: string | undefined;
  /*
   * The metric pipeline rule that hid a metric's place at ingest when the
   * fix was followed (#10832). Such a rule counts nothing: a Redact
   * Attribute rule's replacement is read under the key instead, and a
   * rule that removes the attribute or drops the points leaves nothing to
   * read.
   */
  metricRule?: TelemetryLeakFixMetricRule | undefined;
  /*
   * The names-and-addresses model found it: its records are read again
   * with the model (#10926). Absent from a check made before.
   */
  isFoundByModel?: boolean | undefined;
}

export interface TelemetryLeakFixMetricRule {
  id: string;
  // Its MetricPipelineRuleType: RedactAttribute, RemoveAttribute or Drop.
  ruleType: string;
  // What a Redact Attribute rule writes in the value's place.
  replacement?: string | undefined;
}

// One telemetry store - a service's logs, its spans - the fix is for.
export interface TelemetryLeakFixStore {
  dataStoreId: string;
  // Its DataStoreKind: which of the service's records are counted.
  kind: string;
  // The store's issues the fix is for.
  issueIds: Array<string>;
  places: Array<TelemetryLeakFixPlace>;
  /*
   * How many records of the store the old version sent in the hour its
   * data was last seen - what the new version must send before it can be
   * called fixed. The store's records as a whole, not only those holding
   * the attribute: a fix that removes the attribute leaves none there.
   */
  recordsBefore: number;
  // ISO-8601: the start of that hour.
  recordsBeforeHour?: string | undefined;
}

/*
 * TelemetryLeak: what a code fix of a telemetry leak is watched for - the
 * service whose deploys ship it, and its stores' places and rules.
 */
export interface TelemetryLeakFixBaseline {
  serviceId: string;
  stores: Array<TelemetryLeakFixStore>;
  // The code task in Code that opened the pull request (its first turn).
  taskId?: string | undefined;
  // The values the places' rules changed in the week before the merge.
  valuesChangedBefore: number;
  // ISO-8601: the week read, before the merge.
  from: string;
  to: string;
}

// StoreConfiguration (#10368): one store's issue the fix is for.
export interface StoreConfigurationFixIssue {
  issueId: string;
  dataStoreId: string;
  checkId: string;
}

/*
 * StoreConfiguration: the issues a fix in infrastructure code is for, and
 * what was done while it is watched - each read asked for, and the one
 * notice that it merged and was not applied.
 */
export interface StoreConfigurationFixBaseline {
  issues: Array<StoreConfigurationFixIssue>;
  // The code task in Code that opened the pull request (its first turn).
  taskId?: string | undefined;
  // Who asked OneUptime AI for it: the pull request's author, to OneUptime.
  askedByUserId?: string | undefined;
  // ISO-8601: when the stores were asked to be read again, at once after the merge.
  readAskedAt?: string | undefined;
  // ISO-8601: when they were asked again, a day after the merge.
  dayReadAskedAt?: string | undefined;
  /*
   * ISO-8601: when the store's owners and the pull request's author were
   * told it merged and was not applied - once, never again.
   */
  notAppliedToldAt?: string | undefined;
}

// Profile: the function a ProfileHotspot fix optimizes, and its own-code share before merge.
export interface ProfileFixBaseline {
  // The service whose profiles are read, and whose deploys ship the fix.
  serviceId: string;
  // The slow function and its file, as the profiler names them.
  functionName: string;
  fileName: string;
  // Profile selection passed to ProfileEvidence.resolveKind ("cpu", "wall", etc.).
  profileType: string;
  // Profile category ("cpu", "wall", etc.), used in human-readable summaries.
  category: string;
  // The ProfileHotspot insight that opened the fix, resolved or reopened with it.
  insightId?: string | undefined;
  // 0-100: the function's own-code share of the service's window before merge.
  ownShare: number;
  // Total samples in the service's profile window before merge.
  windowSampleCount: number;
  // Samples through the function before merge.
  functionSampleCount: number;
  // ISO-8601: the window measured before the merge.
  from: string;
  to: string;
}

// What a LogPattern production check measures.
export enum LogPatternFixKind {
  ErrorPattern = "ErrorPattern",
  NoisyPattern = "NoisyPattern",
  ErrorLogSpike = "ErrorLogSpike",
  NoTraceContext = "NoTraceContext",
  SilentFailures = "SilentFailures",
}

// LogPattern: the log problem before merge, and its baseline reading.
export interface LogPatternFixBaseline {
  kind: LogPatternFixKind;
  // The service whose logs are measured; absent for project-wide ErrorLogSpike.
  serviceId?: string | undefined;
  // The originating log insight, resolved or reopened with the fix.
  insightId?: string | undefined;
  // ErrorPattern / NoisyPattern: sanitized message pattern and search text.
  pattern?: string | undefined;
  searchText?: string | undefined;
  // SilentFailures: the failing operation whose requests wrote no logs.
  operationName?: string | undefined;
  /*
   * Baseline counts over [from, to]:
   * - ErrorPattern / ErrorLogSpike: matching error occurrences (matchedCount).
   * - NoisyPattern: matching lines (matchedCount) out of sampled/total lines (totalCount).
   * - NoTraceContext: traced logs (matchedCount) out of total logs (totalCount).
   * - SilentFailures: failed traces with logs (matchedCount) out of failed traces sampled (totalCount).
   */
  matchedCount: number;
  totalCount: number;
  // ISO-8601: the window measured before the merge.
  from: string;
  to: string;
}

// What a MetricHealth production check measures.
export enum MetricHealthFixKind {
  HighCardinalityAttribute = "HighCardinalityAttribute",
  HighCardinalityName = "HighCardinalityName",
  HistogramBuckets = "HistogramBuckets",
  MissingMetrics = "MissingMetrics",
  MissingRequestMetrics = "MissingRequestMetrics",
  MetricDrift = "MetricDrift",
}

// MetricHealth: the metric problem before merge, and its baseline reading.
export interface MetricHealthFixBaseline {
  kind: MetricHealthFixKind;
  // The service whose metrics (or spans) are read; absent only if MetricDrift had no entity.
  serviceId?: string | undefined;
  // The originating metric insight, resolved or reopened with the fix.
  insightId?: string | undefined;
  // HighCardinalityAttribute, HistogramBuckets, MetricDrift: the metric name.
  metricName?: string | undefined;
  // HighCardinalityAttribute: the high-cardinality attribute key.
  attributeKey?: string | undefined;
  // HighCardinalityName: the collapsed name pattern ("job.{id}.duration").
  namePattern?: string | undefined;
  // HistogramBuckets: detected bucket problem ("BelowSmallestBucket" | "AboveLargestBucket" | "NoBuckets").
  bucketProblem?: string | undefined;
  /*
   * Baseline figures over [from, to]:
   * - HighCardinalityAttribute: baselineValue = distinct attribute values; sampleCount = data points.
   * - HighCardinalityName: baselineValue = distinct matching metric names; sampleCount = service data points.
   * - HistogramBuckets: baselineValue = problem bucket share (0-100); sampleCount = histogram observations.
   * - MissingMetrics / MissingRequestMetrics: baselineValue = 0; sampleCount = service spans.
   * - MetricDrift: baselineValue = drifted recent mean; targetValue = prior healthy mean; sampleCount = samples.
   */
  baselineValue: number;
  targetValue?: number | undefined;
  sampleCount: number;
  // HistogramBuckets: true when the baseline histogram had no explicit buckets.
  hasNoBuckets?: boolean | undefined;
  // ISO-8601: the window measured before the merge.
  from: string;
  to: string;
}

// OperationFailure: a failing trace operation's span & error counts before merge (TraceFailingOperation).
export interface OperationFailureFixBaseline {
  serviceId: string;
  spanName: string;
  insightId?: string | undefined;
  spanCount: number;
  failedSpanCount: number;
  // ISO-8601: the window measured before the merge.
  from: string;
  to: string;
}

// MissingStackTrace: a service's exception counts with and without stack traces before merge (ExceptionMissingStackTrace).
export interface MissingStackTraceFixBaseline {
  serviceId: string;
  insightId?: string | undefined;
  totalCount: number;
  withStackTraceCount: number;
  // ISO-8601: the window measured before the merge.
  from: string;
  to: string;
}

// What a RumUx production check measures (#13208).
export enum RumUxFixKind {
  Frustration = "Frustration",
  WebVitals = "WebVitals",
  Funnel = "Funnel",
}

// RumUx: a frontend UX regression (frustration, Web Vitals, or funnel drop) before merge.
export interface RumUxFixBaseline {
  kind: RumUxFixKind;
  // The RUM application whose browser telemetry is measured.
  rumApplicationId: string;
  rumApplicationName?: string | undefined;
  // The originating RUM AIInsight, resolved on Verified and reopened on Regressed.
  insightId?: string | undefined;
  // Scrubbed route pattern (e.g. "/checkout", "/products/:id"); absent for app-wide checks.
  route?: string | undefined;
  // Frustration: dominant spiking signal and optional custom element/signal target.
  dominantSignal?: string | undefined;
  elementOrSignal?: string | undefined;
  // WebVitals: canonical vital key ("lcp" | "inp" | "cls") and exact ClickHouse metric name.
  vitalKey?: "lcp" | "inp" | "cls" | undefined;
  vitalName?: string | undefined;
  // Funnel: saved funnel view id or inferred step transition details.
  savedViewId?: string | undefined;
  funnelName?: string | undefined;
  funnelSource?: "saved-funnel" | "inferred-transition" | undefined;
  stepIndex?: number | undefined;
  fromStepKind?: string | undefined;
  fromStepName?: string | undefined;
  toStepKind?: string | undefined;
  toStepName?: string | undefined;
  /*
   * Pre-merge baseline figures over [from, to]:
   * - Frustration: baselineFrustrationRate (frustration events per session), baselineSampleCount (sessions).
   * - WebVitals: baselineP75 (ms for LCP/INP, score for CLS), baselineSampleCount (observations).
   * - Funnel: baselineConversionRatePercent (regressed rate, 0-100), priorHealthyConversionRatePercent (pre-drop rate, 0-100), baselineSampleCount (entered sessions).
   */
  baselineFrustrationRate?: number | undefined;
  baselineP75?: number | undefined;
  baselineConversionRatePercent?: number | undefined;
  priorHealthyConversionRatePercent?: number | undefined;
  baselineSampleCount: number;
  // ISO-8601: the window measured before the merge.
  from: string;
  to: string;
}

// Which kind of resource a CostOptimization production watch tracks.
export enum CostOptimizationBaselineKind {
  KubernetesWorkload = "KubernetesWorkload",
  CloudResource = "CloudResource",
}

/*
 * CostOptimization (#13211): pre-merge cost/allocation and reliability
 * baseline captured once on the first check after a right-sizing PR merges,
 * then compared post-deploy against both realized savings and reliability
 * guardrails (OOMKills, CPU throttling, p99 latency).
 */
export interface CostOptimizationFixBaseline {
  kind: CostOptimizationBaselineKind;
  // Human-readable target label (workload/container or cloud resource name).
  targetName: string;
  // Kubernetes coordinates, when kind is KubernetesWorkload.
  kubernetesClusterId?: string | undefined;
  clusterName?: string | undefined;
  namespace?: string | undefined;
  controllerKind?: string | undefined;
  controllerName?: string | undefined;
  containerName?: string | undefined;
  // Cloud resource coordinates, when kind is CloudResource.
  cloudAccountId?: string | undefined;
  cloudResourceId?: string | undefined;
  resourceId?: string | undefined;
  // Telemetry service linked to this workload/resource for p99 latency guardrails.
  serviceId?: string | undefined;
  serviceName?: string | undefined;
  // Expected cost or allocation reduction in percent (0-100).
  expectedSavingsPercent: number;
  // Pre-merge cost and request allocation baseline figures over [from, to].
  baselineCpuRequestCores?: number | undefined;
  baselineMemoryRequestBytes?: number | undefined;
  baselineMonthlyCostUsd?: number | undefined;
  costSampleCount: number;
  // Pre-merge reliability guardrail baseline figures over [from, to].
  baselineOomKillCount: number;
  baselineCpuThrottlingPercent?: number | undefined;
  baselineCpuThrottlingSamples?: number | undefined;
  baselineP99LatencyMs?: number | undefined;
  baselineLatencySpanCount?: number | undefined;
  // ISO-8601: the window measured before the merge.
  from: string;
  to: string;
}

// Which LLM failure mode an LlmQuality production watch verifies (#13210).
export enum LlmQualityFixKind {
  BadAnswerRate = "BadAnswerRate",
  ToolLoop = "ToolLoop",
  CostRegression = "CostRegression",
}

/*
 * LlmQuality (#13210): pre-merge OpenTelemetry gen_ai.* quality, tool-loop,
 * cost/token, and p99-latency baseline captured once on the first check after
 * a FixLlmQuality (or LLM insight fix) PR merges. Strictly aggregate metrics
 * and redacted labels only — never prompts, completions, raw tool arguments,
 * or end-user PII.
 */
export interface LlmQualityFixBaseline {
  kind: LlmQualityFixKind;
  // The service whose gen_ai.* spans are measured and whose deploys ship the fix.
  serviceId: string;
  serviceName?: string | undefined;
  model?: string | undefined;
  operationName?: string | undefined;
  agentName?: string | undefined;
  provider?: string | undefined;
  // ToolLoop target metadata (privacy-safe tool name + signature hash only).
  loopedToolName?: string | undefined;
  loopedSignatureHash?: string | undefined;
  toolLoopMode?: "repeated_tool_call" | "turns_spike" | "both" | undefined;
  // CostRegression driver from #13209.
  regressionDriver?:
    | "cost_per_call"
    | "tokens_per_call"
    | "cost_per_conversation"
    | "tokens_per_conversation"
    | undefined;
  // Originating AIInsight(s) resolved on Verified or reopened on Regressed.
  insightId?: string | undefined;
  insightIds?: Array<string> | undefined;
  // Pre-merge aggregate sample counts over [from, to].
  callCount: number;
  conversationCount?: number | undefined;
  // BadAnswerRate baseline figures.
  badAnswerCount?: number | undefined;
  badAnswerRatePercent?: number | undefined;
  // ToolLoop baseline figures.
  loopedConversationCount?: number | undefined;
  toolLoopRatePercent?: number | undefined;
  avgTurnsPerConversation?: number | undefined;
  // CostRegression baseline figures (deduplicated via LlmCountedCallsSql).
  avgCostPerCallUsd?: number | undefined;
  avgTokensPerCall?: number | undefined;
  avgCostPerConversationUsd?: number | undefined;
  avgTokensPerConversation?: number | undefined;
  // Latency non-regression guardrail baseline figures over [from, to].
  p99LatencyMs?: number | undefined;
  latencySpanCount?: number | undefined;
  // ISO-8601: the window measured before the merge.
  from: string;
  to: string;
}

/*
 * Production verdict comment posted back on the merged pull request once
 * FixProductionVerifier settles a terminal Verified or Regressed verdict
 * (Issue #13180). Persisted inside productionBaseline JSONB so comments are
 * deduplicated (and edited in place if Verified later becomes Regressed)
 * without Postgres schema changes.
 */
export interface FixProductionVerdictCommentEvidence {
  status: FixProductionStatus;
  commentId: number;
  commentUrl?: string | undefined;
  posting: "Review" | "Link";
  postedAt: string;
}

/*
 * Git revert pull request opened directly via CodeHostWriter or queued via
 * CodeTaskRuns for a regressed merged fix (Issue #13180).
 */
export interface FixProductionRevertEvidence {
  mode: "Opened" | "Queued";
  branchName?: string | undefined;
  pullRequestUrl?: string | undefined;
  pullRequestNumber?: number | undefined;
  commitSha?: string | undefined;
  aiRunId?: string | undefined;
  triggeredByUserId?: string | undefined;
  createdAt: string;
}

/*
 * Bounded Round-2 code-fix run queued after a merged fix regressed in
 * production (Issue #13180). Automatic follow-ups are capped at 1 per
 * original fix.
 */
export interface FixProductionFollowUpEvidence {
  aiRunId: string;
  trigger: "automatic" | "manual";
  triggeredByUserId?: string | undefined;
  queuedAt: string;
}

/*
 * Mode of an externally registered PR production watch (Issue #13203):
 *   - TargetCheck: verifies a specific target (exception, performance
 *     operation, incident/alert/monitor recurrence, telemetry arrival,
 *     profile function, log pattern, or metric health).
 *   - DeployGuardrail: verifies general service/monitor health after deploy
 *     using FixProductionSideEffectGuard (error rate, p99 latency, new
 *     exceptions, SLO error-budget burn rate).
 */
export enum ExternalPullRequestWatchMode {
  TargetCheck = "TargetCheck",
  DeployGuardrail = "DeployGuardrail",
}

/*
 * Check types accepted by watch_pull_request_in_production (Issue #13203).
 */
export enum ExternalPullRequestCheckType {
  Exception = "Exception",
  Performance = "Performance",
  Recurrence = "Recurrence",
  Telemetry = "Telemetry",
  Profile = "Profile",
  LogPattern = "LogPattern",
  MetricHealth = "MetricHealth",
  DeployGuardrail = "DeployGuardrail",
}

/*
 * Metadata recorded when a human developer, CI job, or external coding agent
 * (Claude Code, Cursor, Codex, Antigravity, etc.) registers an arbitrary PR
 * for automated merge -> deploy -> production verification (Issue #13203).
 * Persisted inside productionBaseline JSONB so zero Postgres schema changes
 * are needed.
 */
export interface ExternalPullRequestWatchMetadata {
  registeredByExternalAgent: boolean;
  mode: ExternalPullRequestWatchMode;
  productionCheck: FixProductionCheck;
  postVerdictComment: boolean;
  registeredBySource?: string | undefined;
  registeredByUserId?: string | undefined;
  registeredAt: string;

  // Target-specific fields (only those relevant to the chosen check are set):
  targetExceptionId?: string | undefined;
  targetExceptionFingerprint?: string | undefined;
  targetServiceId?: string | undefined;
  targetSpanName?: string | undefined;
  targetIncidentId?: string | undefined;
  targetAlertId?: string | undefined;
  targetMonitorIds?: Array<string> | undefined;
  targetSubjectKind?: IncidentAlertAiSubjectKind | undefined;
  targetInsightId?: string | undefined;
  targetTelemetrySignals?: Array<TelemetryFixSignal> | undefined;
  targetTelemetryCandidates?: Array<string> | undefined;
  targetFunctionName?: string | undefined;
  targetFileName?: string | undefined;
  targetProfileType?: string | undefined;
  targetLogKind?: LogPatternFixKind | undefined;
  targetLogPattern?: string | undefined;
  targetLogSearchText?: string | undefined;
  targetMetricKind?: MetricHealthFixKind | undefined;
  targetMetricName?: string | undefined;
  targetMetricAttributeKey?: string | undefined;
  targetMetricNamePattern?: string | undefined;
  targetMetricBucketProblem?: string | undefined;
  targetMetricTargetValue?: number | undefined;
  guardrailWatchHours?: number | undefined;
}

export interface FixProductionBaseline {
  performance?: PerformanceFixBaseline | undefined;
  recurrence?: RecurrenceFixBaseline | undefined;
  telemetry?: TelemetryFixBaseline | undefined;
  telemetryLeak?: TelemetryLeakFixBaseline | undefined;
  storeConfiguration?: StoreConfigurationFixBaseline | undefined;
  profile?: ProfileFixBaseline | undefined;
  logPattern?: LogPatternFixBaseline | undefined;
  metricHealth?: MetricHealthFixBaseline | undefined;
  operationFailure?: OperationFailureFixBaseline | undefined;
  missingStackTrace?: MissingStackTraceFixBaseline | undefined;
  rumUx?: RumUxFixBaseline | undefined;
  costOptimization?: CostOptimizationFixBaseline | undefined;
  llmQuality?: LlmQualityFixBaseline | undefined;
  verdictComment?: FixProductionVerdictCommentEvidence | undefined;
  revert?: FixProductionRevertEvidence | undefined;
  round2FollowUp?: FixProductionFollowUpEvidence | undefined;
  /*
   * Pre-PR Red-to-Green reproduction verification evidence recorded when the
   * pull request opens (issue #13198). Preserved when a post-merge production
   * baseline is written alongside it.
   */
  reproduction?: FixReproductionEvidence | undefined;
  /*
   * External / human-authored PR watch registration metadata (issue #13203).
   * Preserved when post-merge baselines or verdict comments are written.
   */
  externalWatch?: ExternalPullRequestWatchMetadata | undefined;
}

export default FixProductionBaseline;
