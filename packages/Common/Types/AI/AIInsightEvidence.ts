import {
  PerformanceCodeLocation,
  PerformanceFinding,
} from "./CodeFixTaskContext";

/*
 * The JSON persisted on AIInsight.evidence.
 *
 * Evidence is computed DETERMINISTICALLY at detect time and stored verbatim
 * because ClickHouse retention is short — the stored evidence must outlive
 * the raw signals it was computed from (the FixPerformance taskContext
 * precedent: by the time anyone looks, the spans/logs may already be gone).
 * It is rendered in the dashboard and embedded in triage prompts, so every
 * field must carry the real numbers and stand on its own.
 *
 * Exactly one of the per-type sections is set, matching the insight's
 * AIInsightType. These shapes are a wire contract — do not rename
 * fields.
 */

/*
 * One frame of an exception's stack trace in the application's own code -
 * not a library's, a framework's or the runtime's (StackTraceParser's
 * inApp) - as the Exceptions product's AI section reads it: where the code
 * a pull request would change is.
 */
export interface ExceptionInsightFrameEvidence {
  functionName: string;
  fileName: string;
  // 0 when the stack trace named no line.
  lineNumber: number;
}

// Evidence for NewException and ExceptionSpike insights.
export interface ExceptionInsightEvidence {
  exceptionMessage?: string | undefined;
  exceptionType?: string | undefined;
  // Occurrences in the recent (spike) window.
  recentOccurrenceCount?: number | undefined;
  // Average hourly occurrences over the prior baseline window.
  baselineHourlyAverage?: number | undefined;
  // recent rate / baseline rate.
  spikeMultiplier?: number | undefined;
  // Lifetime occurrence count of the exception.
  totalOccurrenceCount?: number | undefined;
  /*
   * How many distinct TelemetryException groups (i.e. stack-trace variants of
   * the same type + normalized message) this finding rolls up. 1 for the
   * ordinary case; higher when one throw site surfaces on several call paths.
   */
  distinctExceptionGroupCount?: number | undefined;
  // ISO-8601 — when the exception was first ever seen.
  firstSeenAt?: string | undefined;
  /*
   * The service the exception was raised in, when its telemetry names one
   * (the exception's primary entity is a service): what an AI rule matches.
   */
  serviceId?: string | undefined;
  /*
   * How many frames its stack trace has: 0 when it was recorded without
   * one. Absent on findings filed before the Exceptions AI section read it.
   */
  stackFrameCount?: number | undefined;
  /*
   * The innermost frames of its stack trace in the application's own code,
   * at most a few (Utils/Exceptions/ExceptionInsight): an empty list is a
   * stack trace of library and runtime frames only. Absent on findings
   * filed before the Exceptions AI section read it.
   */
  ownCodeFrames?: Array<ExceptionInsightFrameEvidence> | undefined;
}

// One exception of a service recorded with no stack trace.
export interface ExceptionStackTraceGroupEvidence {
  telemetryExceptionId: string;
  // Sanitized (ExceptionSanitizer): written by the service, not OneUptime.
  exceptionType: string;
  exceptionMessage: string;
  // Lifetime occurrences.
  occurrenceCount: number;
  // ISO-8601.
  lastSeenAt: string;
}

/*
 * Evidence for ExceptionMissingStackTrace insights: a service whose
 * exceptions over the last day were recorded with no stack trace, so no
 * frame says which of its code raised them (Utils/Exceptions/
 * ExceptionInsight).
 */
export interface ExceptionStackTraceInsightEvidence {
  serviceId: string;
  // ISO-8601: the day read.
  windowStartTime: string;
  windowEndTime: string;
  // The loudest of them, loudest first.
  exceptions: Array<ExceptionStackTraceGroupEvidence>;
  /*
   * All of them: how many kinds of exception, and how often they happened
   * since each was first seen (their lifetime occurrence counts, summed).
   */
  exceptionCount: number;
  occurrenceCount: number;
  /*
   * The service's exceptions of the same day that did carry a stack trace:
   * 0 when none did - its exceptions are recorded without one - else only
   * some places in its code raise exceptions without one.
   */
  withStackTraceCount: number;
}

// Evidence for ErrorLogSpike insights.
export interface LogSpikeInsightEvidence {
  recentErrorCount: number;
  baselineHourlyAverage: number;
  spikeMultiplier: number;
  windowMinutes: number;
  /*
   * What logged the most errors. An entry that is no service - a host, a
   * cluster, a web application - says its kind (the resource's table): it
   * may be called like a service.
   */
  topServices: Array<{
    serviceName: string;
    count: number;
    resourceType?: string | undefined;
  }>;
}

// Evidence for TraceLatencyRegression insights.
export interface LatencyInsightEvidence {
  recentP99Ms: number;
  baselineP99Ms: number;
  regressionMultiplier: number;
  operationName?: string | undefined;
  sampleTraceId?: string | undefined;
  // Deterministic span-tree findings drilled from the sample trace.
  performanceFindings?: Array<PerformanceFinding> | undefined;
  // code.* attribute locations for stack-trace-style repo resolution.
  codeLocations?: Array<PerformanceCodeLocation> | undefined;
}

// Evidence for DataDrift insights: a table's rows, or a data check's value, week over week.
export interface DataDriftInsightEvidence {
  metricName: string;
  // The table's "schema.table", or the check's name.
  subject: string;
  recentMean: number;
  priorMean: number;
  relativeChange: number;
}

// Evidence for MetricDrift insights (week-over-week mean comparison).
export interface MetricDriftInsightEvidence {
  metricName: string;
  primaryEntityId?: string | undefined;
  recentWeekMean: number;
  priorWeekMean: number;
  relativeChangePercent: number;
  recentSampleCount: number;
  priorSampleCount: number;
}

// One side of a DeployRegression: a service's telemetry over one window.
export interface DeployRegressionWindowEvidence {
  durationMinutes: number;
  spanCount: number;
  errorSpanCount: number;
  p99Ms: number;
  exceptionCount: number;
}

// One offending pull (or merge) request resolved from a regressed deploy's commits.
export interface DeployRegressionOffendingPullRequest {
  number: number;
  title?: string | undefined;
  url?: string | undefined;
  authorLogin?: string | undefined;
  mergedAt?: string | undefined;
  // Commit SHAs from the deploy range that pointed at this pull request.
  commitShas: Array<string>;
}

// One production-regression alert comment posted on an offending pull request.
export interface DeployRegressionPostedComment {
  pullRequestNumber: number;
  commentId: number;
  commentUrl: string;
  // "Review" (structured aggregate alert) or "Link" (link-only privacy mode).
  posting: "Review" | "Link";
  // ISO-8601.
  postedAt: string;
}

// Deterministic Kubernetes rollback proposal (`kubectl rollout undo`) filed for a regressed deploy.
export interface DeployRegressionRollbackProposalEvidence {
  status:
    | "Proposed"
    | "AlreadyProposed"
    | "NotKubernetesRollout"
    | "ClusterNotReady"
    | "Refused";
  suggestionId?: string | undefined;
  aiRunId?: string | undefined;
  kubernetesClusterId?: string | undefined;
  kubernetesClusterName?: string | undefined;
  namespace?: string | undefined;
  deploymentName?: string | undefined;
  command?: string | undefined;
  gitOpsWarning?: string | undefined;
  reason?: string | undefined;
}

// Git revert PR remediation option for a non-Kubernetes regressed deploy.
export interface DeployRegressionRevertProposalEvidence {
  status:
    | "Available"
    | "Queued"
    | "AlreadyQueued"
    | "NotApplicable"
    | "Skipped";
  codeRepositoryId?: string | undefined;
  repositoryFullName?: string | undefined;
  // Full commit SHAs to revert (newest first from compare, or the deploy commit).
  revertCommitShas: Array<string>;
  // Base commit SHA from the service's previous deploy, when known.
  previousCommitSha?: string | undefined;
  // Pull request numbers associated with the commits to revert.
  pullRequestNumbers: Array<number>;
  // Ready-to-run CodeRequest prompt for one-click or opt-in automatic revert PR creation.
  requestMessage?: string | undefined;
  // Set when an automatic or one-click CodeRequest AIRun was queued.
  aiRunId?: string | undefined;
  reason?: string | undefined;
}

/*
 * What DeployRegressionResponder resolved and acted on for a DeployRegression
 * insight: offending PRs, PR alert comments posted (or skipped), and either a
 * Kubernetes rollback proposal or a Git revert PR proposal/run.
 */
export interface DeployRegressionResponseEvidence {
  // ISO-8601.
  respondedAt: string;
  // Full commit SHA read from the ChangeEvent (evidence.commitSha is short).
  commitSha?: string | undefined;
  previousCommitSha?: string | undefined;
  // Compare status from CodeHostCommits ("ahead", "behind", "identical", "diverged").
  compareStatus?: string | undefined;
  codeRepositoryId?: string | undefined;
  repositoryFullName?: string | undefined;
  offendingPullRequests: Array<DeployRegressionOffendingPullRequest>;
  commentedPullRequests: Array<DeployRegressionPostedComment>;
  commentSkipReason?: string | undefined;
  kubernetesRollback?: DeployRegressionRollbackProposalEvidence | undefined;
  gitRevert?: DeployRegressionRevertProposalEvidence | undefined;
}

/*
 * Evidence for DeployRegression insights: the recorded change, and the
 * service's telemetry in the window before and after it.
 */
export interface DeployRegressionInsightEvidence {
  // The change event (ChangeEvent) the regression followed.
  changeId: string;
  // ISO-8601.
  changeTime: string;
  changeTitle: string;
  changeType: string;
  version?: string | undefined;
  previousVersion?: string | undefined;
  // Short.
  commitSha?: string | undefined;
  environment?: string | undefined;
  // Where the change was recorded from (oneuptime.change.source).
  source?: string | undefined;
  // What moved, as ChangeImpact words it.
  reasons: Array<string>;
  before: DeployRegressionWindowEvidence;
  after: DeployRegressionWindowEvidence;
  newExceptionTypes: Array<{ exceptionType: string; occurrenceCount: number }>;
  /*
   * Populated by DeployRegressionResponder after routing the finding to
   * rollback proposals, Git revert PRs, and offending PR alert comments.
   */
  response?: DeployRegressionResponseEvidence | undefined;
}

// One function next to the slow one in its profile: a caller or a callee.
export interface ProfileInsightNeighbourEvidence {
  functionName: string;
  fileName: string;
  // 0-100: its time from or below the slow function, as a share of the window.
  share: number;
}

/*
 * Evidence for ProfileHotspot insights: one function of a service's own
 * code, its own-code share of the service's time over the window (the time
 * in it and in the library, runtime and system code it calls), and - when
 * it grew - the share it took in the baseline window.
 */
export interface ProfileInsightEvidence {
  serviceId: string;
  functionName: string;
  // As the profile shows it ("" for a frame with no file).
  fileName: string;
  // The line of its heaviest stack; 0 when the profiler recorded none.
  lineNumber: number;
  /*
   * The kind read, as the Profiler selects it ("cpu", "wall"), and its
   * category (Utils/Profiles/ProfileTypes ProfileCategory).
   */
  profileType: string;
  category: string;
  // Why it was filed: "Hot" (a large share) or "Grew" (ProfileFixReason).
  reason: string;
  // 0-100.
  ownShare: number;
  ownShareBefore?: number | undefined;
  functionSampleCount: number;
  windowSampleCount: number;
  // ISO-8601: the window read, and the one it was compared with.
  windowStartTime: string;
  windowEndTime: string;
  baselineStartTime?: string | undefined;
  baselineEndTime?: string | undefined;
  // Who calls it, and what it spends its time calling, heaviest first.
  callers: Array<ProfileInsightNeighbourEvidence>;
  callees: Array<ProfileInsightNeighbourEvidence>;
}

/*
 * What a failing operation failed with, read off a sample of its failed
 * spans (Utils/Traces/TraceInsight): the most common error of the sample,
 * already sanitized (ExceptionSanitizer) - an error message is written by
 * whatever made the request fail, never by OneUptime.
 */
export interface TraceInsightErrorEvidence {
  // The recorded exception's type and message, when the spans recorded one.
  exceptionType?: string | undefined;
  exceptionMessage?: string | undefined;
  // The top frames of its stack trace, sanitized and cut.
  stackTrace?: string | undefined;
  // The span's own status message, when it set one.
  statusMessage?: string | undefined;
  // The HTTP or RPC status the failed request answered with.
  statusCode?: string | undefined;
  // How many of the sampled failed spans failed with this error.
  sampleMatches: number;
  sampleSize: number;
}

/*
 * Evidence for the Traces product's insights (TraceSlowOperation,
 * TraceFailingOperation, TraceMissingTracing): one service's operation over
 * the window it was read in, and what was found in it. `kind` says which of
 * the three it is; `gap` says, for missing tracing, what the traces lack.
 */
export interface TraceInsightEvidence {
  serviceId: string;
  // "Slow", "Failing" or "MissingTracing" (Utils/Traces/TraceInsight).
  kind: string;
  // MissingTracing only: "NoChildSpans", "UntracedTime" or "SilentFailures".
  gap?: string | undefined;
  // The operation (its span name), absent when the finding is the service's.
  operationName?: string | undefined;
  // ISO-8601: the hour it was read in.
  windowStartTime: string;
  windowEndTime: string;
  // The operation's spans in the window, or the service's.
  spanCount: number;
  failedSpanCount?: number | undefined;
  // The operation's (or the service's) latency over the window.
  p50Ms?: number | undefined;
  p99Ms?: number | undefined;
  // The request the evidence was read from: a slow one, or a failed one.
  sampleTraceId?: string | undefined;
  sampleSpanId?: string | undefined;
  // How long that request took.
  sampleDurationMs?: number | undefined;
  // Slow: the patterns worth fixing in it, the costliest first.
  performanceFindings?: Array<PerformanceFinding> | undefined;
  // UntracedTime: the span whose own work no span under it accounts for.
  untracedSpanName?: string | undefined;
  untracedMs?: number | undefined;
  // Failing: what it failed with.
  error?: TraceInsightErrorEvidence | undefined;
  // NoChildSpans: its busiest operations, to start the tracing from.
  topOperations?: Array<{ name: string; spanCount: number }> | undefined;
  // code.* attribute locations, to find the repository that holds the code.
  codeLocations?: Array<PerformanceCodeLocation> | undefined;
}

/*
 * Evidence for the Logs product's insights (LogErrorPattern,
 * LogMissingLogging, LogNoisyPattern): one service's logs over the hour they
 * were read in, and what was found in them (Utils/Logs/LogInsight). `kind`
 * says which of the three it is; `gap` says, for missing logging, what the
 * logs lack. A message is kept as its pattern - every value that changes
 * from line to line masked (Utils/Telemetry/LogErrorPattern), then
 * sanitized - never as a line was logged: a log line may hold whatever the
 * code put in it.
 */
export interface LogInsightEvidence {
  serviceId: string;
  // "Error", "MissingLogging" or "Noisy" (Utils/Logs/LogInsight).
  kind: string;
  // MissingLogging only: "SilentFailures" or "NoTraceContext".
  gap?: string | undefined;
  // ISO-8601: the hour it was read in.
  windowStartTime: string;
  windowEndTime: string;
  // The service's logs in the window, at every severity.
  logCount: number;
  // Of them, the ones at Error or Fatal severity.
  errorLogCount?: number | undefined;
  // Error and Noisy: the message's pattern, and its lines in the window.
  pattern?: string | undefined;
  patternCount?: number | undefined;
  // The severities its lines were logged at.
  severities?: Array<string> | undefined;
  /*
   * A run of the message's own words, found as written in a line it was
   * logged in: what the Logs viewer and a Logs monitor search the body for.
   */
  searchText?: string | undefined;
  // Noisy: its share of the lines read, and how many were read.
  patternPercent?: number | undefined;
  sampledLogCount?: number | undefined;
  // Error: the traces its lines were logged in, and a few of them.
  traceCount?: number | undefined;
  sampleTraceIds?: Array<string> | undefined;
  // NoTraceContext: the logs that carried a trace id, and the service's spans.
  tracedLogCount?: number | undefined;
  serviceSpanCount?: number | undefined;
  // SilentFailures: the operation, its spans and failed spans in the window.
  operationName?: string | undefined;
  operationSpanCount?: number | undefined;
  failedSpanCount?: number | undefined;
  // SilentFailures: the most recent failed requests read, none of which logged.
  failedSampleSize?: number | undefined;
  sampleTraceId?: string | undefined;
  // SilentFailures: what the failed spans recorded, when they recorded it.
  error?: TraceInsightErrorEvidence | undefined;
  // code.* attribute locations, to find the repository that holds the code.
  codeLocations?: Array<PerformanceCodeLocation> | undefined;
}

// Another attribute of the same metric that also took many values.
export interface MetricInsightAttributeEvidence {
  key: string;
  valueCount: number;
}

/*
 * Evidence for the Metrics product's insights (MetricHighCardinality,
 * MetricHistogramBuckets, MetricMissingMetrics,
 * MetricMissingRequestMetrics): one service's metric - or the service
 * itself, for missing metrics and missing request metrics - over the hour
 * it was read in, and what was found. `kind` says which of the four it is;
 * `shape` says, for a high-cardinality metric, whether an attribute or the
 * metric names carry the values (Utils/Metrics/MetricInsight). No
 * attribute value is ever stored: only its key, how many values it took
 * and what they look like - the values are whatever the code put there,
 * ids and addresses among them.
 */
export interface MetricInsightEvidence {
  serviceId: string;
  // "HighCardinality", "HistogramBuckets", "MissingMetrics" or "MissingRequestMetrics".
  kind: string;
  // HighCardinality only: "Attribute" or "Name".
  shape?: string | undefined;
  // ISO-8601: the hour it was read in.
  windowStartTime: string;
  windowEndTime: string;
  // The metric (HighCardinality by an attribute, HistogramBuckets).
  metricName?: string | undefined;
  // Its unit, as the metric catalog records it, when it has one.
  unit?: string | undefined;
  // Its data points in the hour (for metric names: theirs together).
  dataPointCount?: number | undefined;
  // HighCardinality by an attribute: the attribute and its values.
  attributeKey?: string | undefined;
  attributeValueCount?: number | undefined;
  /*
   * What the values look like: "Number", "Uuid", "HexId", "UrlWithIds",
   * "Email", "Timestamp", "Text" or "Mixed" (MetricValueShape).
   */
  valueShape?: string | undefined;
  // Other attributes of the metric that also took many values, worst first.
  otherAttributes?: Array<MetricInsightAttributeEvidence> | undefined;
  /*
   * The SDK already folds the metric's new series into one overflow series
   * (otel.metric.overflow): it reached its own cardinality limit.
   */
  hasOverflow?: boolean | undefined;
  // HighCardinality by the names: the names with their ids collapsed.
  namePattern?: string | undefined;
  nameCount?: number | undefined;
  /*
   * HistogramBuckets: where its values fall - "BelowSmallestBucket",
   * "AboveLargestBucket" or "NoBuckets" (MetricBucketProblem) - and the
   * share of them there, 0-100.
   */
  bucketProblem?: string | undefined;
  bucketShare?: number | undefined;
  // The values it recorded, as the gate counted them.
  valueCount?: number | undefined;
  // Its bucket bounds: how many, the smallest above zero and the largest.
  boundCount?: number | undefined;
  smallestBound?: number | undefined;
  largestBound?: number | undefined;
  // Its bounds are the OpenTelemetry SDKs' default ones.
  hasDefaultBounds?: boolean | undefined;
  // The smallest and largest values recorded, when the SDK sent them.
  minValue?: number | undefined;
  maxValue?: number | undefined;
  /*
   * MissingMetrics and MissingRequestMetrics: the service's spans in the
   * hour, and its failed ones.
   */
  spanCount?: number | undefined;
  failedSpanCount?: number | undefined;
  /*
   * MissingMetrics: its busiest operations, to start the metrics from.
   * MissingRequestMetrics: its busiest requests - the spans where work
   * enters it.
   */
  topOperations?: Array<{ name: string; spanCount: number }> | undefined;
  // Both: the language its telemetry SDK reported, when it did.
  sdkLanguage?: string | undefined;
  /*
   * MissingRequestMetrics: what its requests are, as its entry spans say -
   * "Http", "Rpc" or "Messaging" (MetricServedProtocol), in that order -
   * and so which request metrics it lacks.
   */
  servedProtocols?: Array<string> | undefined;
  /*
   * MissingRequestMetrics: the metrics it sent in the hour - its busiest
   * few by name, and how many there were when the hour's read held them
   * all - so its metrics reach OneUptime, only none for its requests.
   */
  sentMetricNames?: Array<string> | undefined;
  sentMetricCount?: number | undefined;
}

// Per-issue counts for an LLM bad-answer spike (always aggregate counts, never content).
export interface LlmBadAnswerIssueBreakdownEvidence {
  failed: number;
  refused: number;
  cutOff: number;
  empty: number;
  flagged: number;
}

// One sanitized finish reason and its count in the bad-answer window.
export interface LlmFinishReasonCountEvidence {
  reason: string;
  count: number;
}

/*
 * Evidence for LlmBadAnswerSpike insights: aggregate bad-answer counts,
 * rates, issue breakdown, and sanitized finish reasons for one
 * (service, model, operation) slice over OpenTelemetry gen_ai.* spans.
 * Strictly privacy-safe: never stores prompts, completions, or user PII.
 */
export interface LlmBadAnswerInsightEvidence {
  serviceId?: string | undefined;
  serviceName?: string | undefined;
  model?: string | undefined;
  operationName?: string | undefined;
  provider?: string | undefined;
  // ISO-8601: the recent spike window and its prior baseline window.
  windowStartTime: string;
  windowEndTime: string;
  baselineStartTime: string;
  baselineEndTime: string;
  recentCallCount: number;
  recentBadAnswerCount: number;
  // 0-100.
  recentBadAnswerRatePercent: number;
  baselineCallCount: number;
  baselineBadAnswerCount: number;
  // 0-100.
  baselineBadAnswerRatePercent: number;
  // Finite recent / baseline rate ratio (using a continuity floor when baseline is 0%).
  rateMultiplier: number;
  // Percentage-point jump: recentBadAnswerRatePercent - baselineBadAnswerRatePercent.
  rateDeltaPercentagePoints: number;
  issueBreakdown: LlmBadAnswerIssueBreakdownEvidence;
  topIssue?: string | undefined;
  topFinishReasons?: Array<LlmFinishReasonCountEvidence> | undefined;
  sampleTraceId?: string | undefined;
}

// One tool caught in a repeated-call loop (redacted signature hash only, never raw arguments).
export interface LlmLoopedToolEvidence {
  toolName: string;
  // Privacy-safe deterministic hash of (toolName, arguments); never raw argument values.
  signatureHash?: string | undefined;
  maxConsecutiveRepeats: number;
  maxRepeatedCallsInConversation: number;
  affectedConversationCount: number;
  totalLoopToolCalls: number;
}

/*
 * Evidence for LlmToolLoop insights: repeated identical tool calls within
 * agent conversations and/or a turns-per-conversation spike above baseline.
 * Strictly privacy-safe: never stores prompts, completions, raw tool args,
 * conversation titles, or user PII.
 */
export interface LlmToolLoopInsightEvidence {
  serviceId?: string | undefined;
  serviceName?: string | undefined;
  agentName?: string | undefined;
  model?: string | undefined;
  provider?: string | undefined;
  detectionMode: "repeated_tool_call" | "turns_spike" | "both";
  // ISO-8601.
  windowStartTime: string;
  windowEndTime: string;
  baselineStartTime?: string | undefined;
  baselineEndTime?: string | undefined;
  // Repeated-tool-call evidence (present when detectionMode is repeated_tool_call or both).
  loopedToolName?: string | undefined;
  loopedSignatureHash?: string | undefined;
  maxConsecutiveRepeats?: number | undefined;
  maxRepeatedCallsInConversation?: number | undefined;
  affectedConversationCount?: number | undefined;
  totalLoopToolCalls?: number | undefined;
  topLoopedTools?: Array<LlmLoopedToolEvidence> | undefined;
  // Turns-per-conversation spike evidence (present when detectionMode is turns_spike or both).
  recentConversationCount?: number | undefined;
  recentAvgTurnsPerConversation?: number | undefined;
  recentMaxTurnsPerConversation?: number | undefined;
  baselineConversationCount?: number | undefined;
  baselineAvgTurnsPerConversation?: number | undefined;
  turnsMultiplier?: number | undefined;
  sampleTraceId?: string | undefined;
}

/*
 * Evidence for LlmCostRegression insights: average USD cost and token usage
 * per call and per conversation compared against the prior 24h/7d baseline
 * or a recent deploy. Strictly privacy-safe: aggregate metrics only.
 */
export interface LlmCostRegressionInsightEvidence {
  serviceId?: string | undefined;
  serviceName?: string | undefined;
  model?: string | undefined;
  operationName?: string | undefined;
  provider?: string | undefined;
  regressionDriver:
    | "cost_per_call"
    | "tokens_per_call"
    | "cost_per_conversation"
    | "tokens_per_conversation";
  baselineKind: "prior_24h" | "prior_7d" | "post_deploy";
  // ISO-8601.
  windowStartTime: string;
  windowEndTime: string;
  baselineStartTime: string;
  baselineEndTime: string;
  recentCallCount: number;
  baselineCallCount: number;
  recentConversationCount?: number | undefined;
  baselineConversationCount?: number | undefined;
  recentTotalCostUsd: number;
  baselineTotalCostUsd: number;
  recentAvgCostPerCallUsd: number;
  baselineAvgCostPerCallUsd: number;
  costPerCallMultiplier: number;
  recentAvgTokensPerCall: number;
  baselineAvgTokensPerCall: number;
  tokensPerCallMultiplier: number;
  recentAvgInputTokensPerCall: number;
  recentAvgOutputTokensPerCall: number;
  baselineAvgInputTokensPerCall: number;
  baselineAvgOutputTokensPerCall: number;
  recentAvgCostPerConversationUsd?: number | undefined;
  baselineAvgCostPerConversationUsd?: number | undefined;
  costPerConversationMultiplier?: number | undefined;
  recentAvgTokensPerConversation?: number | undefined;
  baselineAvgTokensPerConversation?: number | undefined;
  tokensPerConversationMultiplier?: number | undefined;
  estimatedDailyCostIncreaseUsd?: number | undefined;
  costIncreasePercent?: number | undefined;
  // Populated when a recent ChangeEvent deploy on the service precedes the regression.
  deployChangeId?: string | undefined;
  deployVersion?: string | undefined;
  deployCommitSha?: string | undefined;
  deployTime?: string | undefined;
}

export interface AIInsightImpactPriorityFactorEvidence {
  key: string;
  label: string;
  rawScore: number;
  normalizedWeight: number;
  contribution: number;
  summary?: string | undefined;
}

/*
 * Cross-cutting business and user impact priority computed deterministically
 * by ImpactPriorityScorer / InsightPriorityRanker and persisted inside the
 * existing AIInsight.evidence JSONB column. Present alongside whichever
 * per-type section above matches the insight's AIInsightType.
 */
export interface AIInsightImpactPriorityEvidence {
  score: number;
  band: string;
  explanation: string;
  explanationSentences?: Array<string> | undefined;
  availableFactorCount: number;
  totalFactorCount: number;
  factors: Array<AIInsightImpactPriorityFactorEvidence>;
  affectedUsers?: number | undefined;
  sloBurnRate?: number | undefined;
  serviceTier?: string | undefined;
  connectedServiceCount?: number | undefined;
  dependentServiceCount?: number | undefined;
  rumFrustratedSessionRatePercent?: number | undefined;
  rumConversionDropPercent?: number | undefined;
  dailyCostIncreaseUsd?: number | undefined;
  costIncreasePercent?: number | undefined;
  scoredAt: string;
}

// One file matched in CODEOWNERS for an insight's broken or slow code.
export interface CodeOwnersMatchedFileEvidence {
  filePath: string;
  owners: Array<string>;
}

/*
 * Code-owner routing resolved from a connected repository's CODEOWNERS file
 * during insight triage (#13184): tells engineers, AI triage, and downstream
 * notifications which teams and handles own the code behind the finding.
 */
export interface CodeOwnersInsightEvidence {
  codeRepositoryId?: string | undefined;
  repositoryFullName: string;
  codeOwnersPath: string;
  owners: Array<string>;
  userHandles: Array<string>;
  teamHandles: Array<string>;
  emails: Array<string>;
  matchedFiles: Array<CodeOwnersMatchedFileEvidence>;
}

/*
 * Release or deploy correlated with a RUM UX regression: either a recent
 * ChangeEvent or an appVersion shift observed across the comparison windows.
 */
export interface RumUxReleaseCorrelationEvidence {
  changeId?: string | undefined;
  // ISO-8601.
  changeTime?: string | undefined;
  changeTitle?: string | undefined;
  changeType?: string | undefined;
  appVersion?: string | undefined;
  previousAppVersion?: string | undefined;
  // Short commit SHA when present on the correlated change event.
  commitSha?: string | undefined;
}

// Per-signal breakdown of frustration events on a RUM route.
export interface RumFrustrationSignalBreakdown {
  rageClicks: number;
  deadClicks: number;
  errorClicks: number;
  refreshRage: number;
  customFrustrationSignals: number;
}

/*
 * Evidence for RumFrustrationSpike insights: a RUM application route (and
 * optional custom element/signal target) where rage clicks, dead clicks,
 * error clicks, or total frustration jumped sharply above baseline.
 */
export interface RumFrustrationInsightEvidence {
  rumApplicationId: string;
  rumApplicationName?: string | undefined;
  // Scrubbed path where frustration spiked (never query params or PII).
  route: string;
  // Application-defined custom element/signal name when present.
  elementOrSignal?: string | undefined;
  // Dominant spiking signal: "rageClick" | "deadClick" | "errorClick" | "refreshRage" | "customSignal" | "total".
  dominantSignal: string;
  // ISO-8601 windows compared.
  windowStartTime: string;
  windowEndTime: string;
  baselineStartTime: string;
  baselineEndTime: string;
  recentSessionCount: number;
  recentFrustratedSessionCount: number;
  recentFrustrationEventCount: number;
  recentFrustrationRatePerSession: number;
  recentSignals: RumFrustrationSignalBreakdown;
  baselineSessionCount: number;
  baselineFrustratedSessionCount: number;
  baselineFrustrationEventCount: number;
  baselineFrustrationRatePerSession: number;
  baselineSignals: RumFrustrationSignalBreakdown;
  // Recent rate / effective baseline rate for the dominant signal.
  spikeMultiplier: number;
  // Sample anonymized session IDs for replay investigation (no user PII).
  sampleSessionIds?: Array<string> | undefined;
  releaseCorrelation?: RumUxReleaseCorrelationEvidence | undefined;
}

/*
 * Evidence for RumWebVitalsRegression insights: a RUM application (or route
 * pattern) whose p75 LCP, INP, or CLS crossed into Poor or regressed sharply
 * compared to its prior baseline.
 */
export interface RumWebVitalsInsightEvidence {
  rumApplicationId: string;
  rumApplicationName?: string | undefined;
  vitalKey: "lcp" | "inp" | "cls";
  vitalLabel: string;
  // Exact metric name alias matched in ClickHouse (e.g. "web_vital.lcp").
  metricName: string;
  unit: "ms" | "score";
  // Route pattern when reported via app.route / url.template; absent for app-wide.
  route?: string | undefined;
  routeAttribute?: string | undefined;
  // ISO-8601 windows compared.
  windowStartTime: string;
  windowEndTime: string;
  baselineStartTime: string;
  baselineEndTime: string;
  recentP75: number;
  baselineP75: number;
  recentSampleCount: number;
  baselineSampleCount: number;
  absoluteDelta: number;
  relativeChangePercent: number;
  recentRating: string;
  baselineRating: string;
  reasons: Array<string>;
  releaseCorrelation?: RumUxReleaseCorrelationEvidence | undefined;
}

// Signals correlated with a product analytics funnel conversion drop.
export interface ProductFunnelCorrelationEvidence {
  recentErrorSessionRatePercent?: number | undefined;
  baselineErrorSessionRatePercent?: number | undefined;
  errorRateDeltaPercentagePoints?: number | undefined;
  recentNetworkP95Ms?: number | undefined;
  baselineNetworkP95Ms?: number | undefined;
  recentNetworkErrorRatePercent?: number | undefined;
  baselineNetworkErrorRatePercent?: number | undefined;
  release?: RumUxReleaseCorrelationEvidence | undefined;
  reasons: Array<string>;
}

/*
 * Evidence for ProductFunnelDrop insights: a step-conversion drop in a saved
 * product analytics funnel or inferred event transition, with optional client
 * error, slow/failing network, or release correlation.
 */
export interface ProductFunnelDropInsightEvidence {
  rumApplicationId: string;
  rumApplicationName?: string | undefined;
  savedViewId?: string | undefined;
  funnelName: string;
  funnelSource: "saved-funnel" | "inferred-transition";
  // 1-based transition index (1 = Step 1 -> Step 2).
  stepIndex: number;
  fromStepKind: string;
  fromStepName: string;
  toStepKind: string;
  toStepName: string;
  // ISO-8601 windows compared.
  windowStartTime: string;
  windowEndTime: string;
  baselineStartTime: string;
  baselineEndTime: string;
  recentEnteredCount: number;
  recentConvertedCount: number;
  // 0-100 percentage scale.
  recentConversionRatePercent: number;
  baselineEnteredCount: number;
  baselineConvertedCount: number;
  // 0-100 percentage scale.
  baselineConversionRatePercent: number;
  // Positive numbers indicate conversion fell.
  percentagePointDrop: number;
  relativeDropPercent: number;
  correlation?: ProductFunnelCorrelationEvidence | undefined;
}

// One correlated finding summarized inside an Insight Episode's unified evidence.
export interface AIInsightCorrelatedFindingSummary {
  fingerprint: string;
  insightType: string;
  title: string;
  severity: string;
  serviceId?: string | undefined;
  serviceName?: string | undefined;
  isPrimary: boolean;
}

/*
 * Multi-detector correlation metadata computed deterministically by
 * InsightCorrelator (#13195) and persisted inside the existing
 * AIInsight.evidence JSONB column. Clusters co-occurring findings sharing a
 * service (or 1-hop connected Service Map edge) and overlapping time/deploy
 * window into one Insight Episode with a single primary root finding and
 * single coordinated fix dispatch.
 */
export interface AIInsightCorrelationEvidence {
  // Stable deterministic identifier shared by every insight in this episode.
  episodeKey: string;
  // True for the single primary root finding of the episode; false for secondary siblings.
  isPrimary: boolean;
  // Fingerprint of the episode's primary root finding (equals own fingerprint when isPrimary is true).
  primaryFingerprint: string;
  // Total number of correlated insights in the episode (primary + siblings).
  correlatedCount: number;
  // Distinct AIInsightType values observed across the episode, in primary-priority order.
  correlatedTypes: Array<string>;
  // Bounded summaries of findings in the episode (primary first, then siblings in priority order).
  correlatedSummaries: Array<AIInsightCorrelatedFindingSummary>;
  // Concise unified episode summary listing correlated signals and affected services (capped).
  unifiedSummary?: string | undefined;
  // Deduplicated affected service names or ids across the episode (capped).
  correlatedServices?: Array<string> | undefined;
  // Commit SHA anchoring the episode, when present.
  commitSha?: string | undefined;
  // Release version anchoring the episode, when present.
  releaseVersion?: string | undefined;
  // True on secondary siblings so only ONE coordinated fix PR / triage is dispatched per episode.
  suppressDuplicateFixDispatch: boolean;
  // Number of findings omitted from correlatedSummaries when the cap was reached.
  truncatedSiblingCount?: number | undefined;
  // ISO-8601 timestamp when correlation was computed.
  correlatedAt?: string | undefined;
}

/*
 * One variant's measured telemetry within a FeatureFlagRegression insight.
 */
export interface FeatureFlagVariantEvidence {
  variant: string;
  spanCount: number;
  errorSpanCount: number;
  errorRatePercent: number;
  p99LatencyMs: number;
  exceptionCount: number;
  exceptionRatePercent: number;
  rumSessionCount?: number | undefined;
  rumErrorSessionCount?: number | undefined;
}

/*
 * Evidence for FeatureFlagRegression insights: the OTel feature flag key,
 * provider, suspect variant vs baseline/control cohort over the detection
 * window, and the exact signals that regressed.
 */
export interface FeatureFlagRegressionInsightEvidence {
  serviceId: string;
  flagKey: string;
  providerName?: string | undefined;
  suspectVariant: string;
  baselineVariant: string;
  // ISO-8601: the window read.
  windowStartTime: string;
  windowEndTime: string;
  // Which statistical gates fired ("error_rate", "p99_latency", "exception_rate", "rum_error_rate").
  signals: Array<string>;
  // Human-readable deterministic explanation sentences.
  reasons: Array<string>;
  suspect: FeatureFlagVariantEvidence;
  baseline: FeatureFlagVariantEvidence;
  sampleTraceId?: string | undefined;
  variantCount: number;
}

export interface AIInsightEvidence {
  exception?: ExceptionInsightEvidence | undefined;
  logSpike?: LogSpikeInsightEvidence | undefined;
  latency?: LatencyInsightEvidence | undefined;
  metricDrift?: MetricDriftInsightEvidence | undefined;
  dataDrift?: DataDriftInsightEvidence | undefined;
  deployRegression?: DeployRegressionInsightEvidence | undefined;
  featureFlagRegression?: FeatureFlagRegressionInsightEvidence | undefined;
  profile?: ProfileInsightEvidence | undefined;
  trace?: TraceInsightEvidence | undefined;
  exceptionStackTrace?: ExceptionStackTraceInsightEvidence | undefined;
  log?: LogInsightEvidence | undefined;
  metric?: MetricInsightEvidence | undefined;
  llmBadAnswer?: LlmBadAnswerInsightEvidence | undefined;
  llmToolLoop?: LlmToolLoopInsightEvidence | undefined;
  llmCostRegression?: LlmCostRegressionInsightEvidence | undefined;
  rumFrustration?: RumFrustrationInsightEvidence | undefined;
  rumWebVitals?: RumWebVitalsInsightEvidence | undefined;
  productFunnel?: ProductFunnelDropInsightEvidence | undefined;
  impactPriority?: AIInsightImpactPriorityEvidence | undefined;
  codeOwners?: CodeOwnersInsightEvidence | undefined;
  correlation?: AIInsightCorrelationEvidence | undefined;
}

export default AIInsightEvidence;
