import ObjectID from "../../../../../Types/ObjectID";
import OneUptimeDate from "../../../../../Types/Date";
import AIInsight from "../../../../../Models/DatabaseModels/AIInsight";
import Project from "../../../../../Models/DatabaseModels/Project";
import AIInsightEvidence from "../../../../../Types/AI/AIInsightEvidence";
import AIInsightStatus, {
  AIInsightStatusHelper,
} from "../../../../../Types/AI/AIInsightStatus";
import AIInsightType from "../../../../../Types/AI/AIInsightType";
import ExceptionAIClassification from "../../../../../Types/AI/ExceptionAIClassification";
import AIInsightService from "../../../../Services/AIInsightService";
import ProjectService from "../../../../Services/ProjectService";
import TelemetryExceptionService from "../../../../Services/TelemetryExceptionService";
import { AI_INSIGHT_TRIAGE_FEATURE } from "../../../../Services/AIService";
import AIInvestigationEngine from "../AIInvestigationEngine";
import AIInvestigationQueue from "../InvestigationQueue";
import InsightFixRouting, { InsightFixRoutingResult } from "./FixRouting";
import { ConfidenceSignal } from "../ConfidenceSignal";
import {
  ObservabilityAssistantExtraTool,
  ObservabilityAssistantResult,
} from "../../Chat/ObservabilityAssistant";
import ToolResultSerializer from "../../Toolbox/Serializer";
import logger from "../../../Logger";
import McpEventBroadcaster from "../../../Mcp/McpEventBroadcaster";
import CaptureSpan from "../../../Telemetry/CaptureSpan";
import { findLabelledValues } from "../../LabelledAnswerLines";
import ToolOutputPager from "../../Chat/ToolOutputPager";
import McpInvestigationTools from "../../Mcp/McpInvestigationTools";
import McpRunToolkit from "../../Mcp/McpRunToolkit";
import TelemetryAiRules, {
  TELEMETRY_AI_PROJECT_SELECT,
} from "../../TelemetryAi/TelemetryAiRules";
import {
  TELEMETRY_AI_LANES,
  TelemetryAiLane,
  TelemetryAiWork,
  getTelemetryAiLaneOfInsightType,
} from "../../../../../Types/AI/TelemetryAi";
import {
  CodeRepositoryAllowance,
  NO_CODE_REPOSITORY,
} from "../../../../../Types/CodeRepository/CodeRepositoryAllowance";
import ReadAudienceReader from "../../../ReadAudience/ReadAudienceReader";
import ReadAudience from "../../../../../Types/BaseDatabase/ReadAudience";
import ReadAudiencePermission from "../../../../Types/Database/Permissions/ReadAudiencePermission";
import CodeOwnersTriageContext, {
  CodeOwnersTriageRouting,
  formatCodeOwnersForTriageContext,
  toInsightCodeOwnersEvidence,
} from "../../../CodeRepository/CodeOwnersTriageContext";

// What a telemetry lane's problem is triaged with (getTelemetryAiScope).
interface TelemetryAiTriageScope {
  codeRepositoryAllowance: CodeRepositoryAllowance;
  extraTools: Array<ObservabilityAssistantExtraTool>;
  additionalInstructions?: string | undefined;
  close?: (() => Promise<void>) | undefined;
}

/*
 * AI SRE — per-insight preventive triage.
 *
 * A deterministic detector filed a AIInsight; this runner executes the
 * budgeted, read-only Investigation AIRun that triages it: most likely root
 * cause, estimated blast radius, ONE recommended next action — every claim
 * cited. Structurally a sibling of IncidentInvestigationRunner: the queue
 * claims the run and dispatches here; the shared engine owns the run
 * lifecycle, the agent loop and the confidence signal.
 *
 * The difference is the OUTPUT SINK. Insights never page and never open
 * incidents (the roadmap's Preventive-lane rule), so postAnalysis writes the
 * summary onto the insight row and NOTHING else — the quiet inbox.
 *
 * Everyone who may see the insight reads that summary: who may read the
 * service it is about, or the whole project for an insight about none
 * (AIInsight's @OwnedThrough). So the triage reads only what all of them
 * may read (#9612): every kind no role reads only by owner or label whole,
 * and otherwise as nobody in particular may read it, beside the insight's
 * own service (ReadAudienceReader, subject: the insight).
 */

/*
 * Cap on the rendered evidence JSON embedded in the triage prompt. Latency
 * evidence carries span-tree findings that can be large; the numbers matter,
 * an exhaustive span listing does not.
 */
const MAX_RENDERED_EVIDENCE_CHARS: number = 4000;

// What a "Classification:" line names.
const CLASSIFICATION_VALUE: RegExp =
  /(code-fault|user-error|expected-denial|infrastructure|unknown)\b/iy;

/*
 * The preventive-triage framing, prepended to the subject description. The
 * engine's persona is written for a just-declared incident/alert, so the
 * request context must recast the situation before the insight is described
 * (the engine embeds contextSummary into the investigation question — the
 * same mechanism the incident runner uses to convey its subject).
 */
const PREVENTIVE_TRIAGE_FRAMING: string = `IMPORTANT — this is PREVENTIVE TRIAGE, not an incident investigation: NO incident or alert exists and nobody has been paged. A deterministic statistical sensor (no AI involved) watched this project's telemetry and filed the finding described below, with the evidence it computed. Your job:
- Establish the most likely root cause of the finding.
- Estimate the blast radius: which services/users/operations are affected, and how badly.
- Recommend exactly ONE next action (the single most useful thing an engineer should do first).
Cite the evidence for every factual claim. If the telemetry cannot support a conclusion, say so plainly. Do not refer to "the incident" — there is none.

CLASSIFICATION — you MUST end your analysis with one line in EXACTLY this format, on its own line, with nothing after it:
Classification: <verdict>
where <verdict> is exactly one of: code-fault, user-error, expected-denial, infrastructure, unknown.
- code-fault: a defect in the monitored code that a code change should fix.
- user-error: an expected consequence of invalid end-user input (bad parameters, malformed values, garbage in a URL). The code rejected it correctly; the input was wrong.
- expected-denial: an intentional check doing its job — authentication/authorization failures, plan or paywall rejections, rate limits, or security scanners/fuzzers tripping validation on purpose-built probes.
- infrastructure: an environmental condition (network timeout, connection reset, resource exhaustion, dependency outage) rather than a logic defect.
- unknown: the evidence does not support a confident verdict.
This verdict gates automation: ONLY code-fault findings may get an automatic fix pull request, so classify conservatively — when torn between code-fault and anything else, pick the other one.`;

/*
 * The framing of a telemetry lane's problem - slow code a service's
 * profiles show - in place of the preventive one: what to establish is why
 * the code costs that much and whether a change can win it back.
 */
const PROFILE_TRIAGE_FRAMING: string = `IMPORTANT — this is PERFORMANCE TRIAGE, not an incident investigation: NO incident or alert exists and nobody has been paged. A deterministic sensor (no AI involved) read this service's continuous profiles and found the function described below - part of the application's own code - taking a large or growing share of the service's time, with the numbers it computed. Your job:
- Establish why that function costs that much: read its code with the code tools when a repository holds it, and its callers and callees with the profile tools.
- Say whether the cost is avoidable (repeated or unnecessary work, an expensive call inside a loop, a missing cache, a slow algorithm, contention) or inherent to what the service does.
- Recommend exactly ONE change most likely to win the time back, naming the file it is in.
Cite the evidence for every factual claim. If the telemetry and the code cannot support a conclusion, say so plainly. Do not refer to "the incident" — there is none.

CLASSIFICATION — you MUST end your analysis with one line in EXACTLY this format, on its own line, with nothing after it:
Classification: <verdict>
where <verdict> is exactly one of: code-fault, user-error, expected-denial, infrastructure, unknown.
- code-fault: the application's code does avoidable work that a code change should remove.
- infrastructure: the cost comes from the environment (CPU limits or throttling, garbage collector or runtime settings, a slow dependency) rather than the code.
- unknown: the evidence does not support a confident verdict.
user-error and expected-denial do not apply to performance findings: do not use them.`;

/*
 * The Traces product's AI section's three kinds of problem (Utils/Traces/
 * TraceInsight), each framed for what is to be established: why an
 * operation's requests repeat costly work, why an operation fails - whose
 * verdict decides whether its pull request may open on its own - and what a
 * trace lacks to say why.
 */
const TRACE_SLOW_TRIAGE_FRAMING: string = `IMPORTANT — this is PERFORMANCE TRIAGE, not an incident investigation: NO incident or alert exists and nobody has been paged. A deterministic sensor (no AI involved) read this service's traces and found the operation described below slow, with the pattern its slowest request repeats and the numbers it computed. Your job:
- Establish why the operation does this work this way: read its code with the code tools when a repository holds it, and its traces with the trace tools.
- Say whether the cost is avoidable (a query or call made once per item instead of once, calls made one after another that could run together, a slow query missing an index, a missing cache) or inherent to what the operation does.
- Recommend exactly ONE change most likely to win the time back, naming the file it is in.
Cite the evidence for every factual claim. If the telemetry and the code cannot support a conclusion, say so plainly. Do not refer to "the incident" — there is none.

CLASSIFICATION — you MUST end your analysis with one line in EXACTLY this format, on its own line, with nothing after it:
Classification: <verdict>
where <verdict> is exactly one of: code-fault, user-error, expected-denial, infrastructure, unknown.
- code-fault: the application's code does avoidable work that a code change should remove.
- infrastructure: the time is spent in the environment (a slow dependency, the network, CPU limits) rather than in the code.
- unknown: the evidence does not support a confident verdict.
user-error and expected-denial do not apply to performance findings: do not use them.`;

const TRACE_FAILING_TRIAGE_FRAMING: string = `IMPORTANT — this is PREVENTIVE TRIAGE of a failing operation, not an incident investigation: NO incident or alert exists and nobody has been paged. A deterministic sensor (no AI involved) read this service's traces and found the operation described below failing, with the error its most recent failures recorded and the numbers it computed. Your job:
- Establish why it fails: read the code that raised the error with the code tools when a repository holds it, and the failed requests with the trace tools.
- Say whether the failures are a defect in the code, a failure the code means (input it refuses correctly, an intentional denial), or the environment (a dependency down, a timeout, a limit).
- Recommend exactly ONE next action, naming the file it is in when it is a code change.
Cite the evidence for every factual claim. If the telemetry and the code cannot support a conclusion, say so plainly. Do not refer to "the incident" — there is none.

CLASSIFICATION — you MUST end your analysis with one line in EXACTLY this format, on its own line, with nothing after it:
Classification: <verdict>
where <verdict> is exactly one of: code-fault, user-error, expected-denial, infrastructure, unknown.
- code-fault: a defect in the operation's code that a code change should fix.
- user-error: the callers send input the operation refuses, correctly.
- expected-denial: an intentional check doing its job — authentication or authorization failures, plan or paywall rejections, rate limits.
- infrastructure: an environmental condition (a dependency outage, a network timeout, resource exhaustion) rather than a logic defect.
- unknown: the evidence does not support a confident verdict.
This verdict gates automation: ONLY code-fault findings may get an automatic fix pull request, so classify conservatively — when torn between code-fault and anything else, pick the other one.`;

const TRACE_TRACING_TRIAGE_FRAMING: string = `IMPORTANT — this is OBSERVABILITY TRIAGE, not an incident investigation: NO incident or alert exists and nobody has been paged. A deterministic sensor (no AI involved) read this service's traces and found that they cannot say why the service or operation described below is slow or fails: its requests record nothing inside them, or most of a slow request's time has no span under it, or its failures record neither an error message nor an exception. Your job:
- Establish what the code does where the tracing is missing: read it with the code tools when a repository holds it.
- Say which spans, attributes or recorded errors would let the next slow or failing request say why.
- Recommend exactly ONE instrumentation change, naming the file it goes in.
Cite the evidence for every factual claim. If the telemetry and the code cannot support a conclusion, say so plainly. Do not refer to "the incident" — there is none.

CLASSIFICATION — you MUST end your analysis with one line in EXACTLY this format, on its own line, with nothing after it:
Classification: <verdict>
where <verdict> is exactly one of: code-fault, user-error, expected-denial, infrastructure, unknown.
- code-fault: the code lacks instrumentation that a code change should add.
- infrastructure: the tracing is set up outside this code (an agent, a collector, a proxy, a sampling rule) and the change belongs there.
- unknown: the evidence does not support a confident verdict.
user-error and expected-denial do not apply to tracing findings: do not use them.`;

/*
 * The Exceptions product's AI section's finding that is not about one
 * exception (Utils/Exceptions/ExceptionInsight): a service whose exceptions
 * carry no stack trace. New and rising exceptions keep the preventive
 * framing above - it is the exceptions' own - whichever works on them.
 */
const EXCEPTION_STACK_TRACE_TRIAGE_FRAMING: string = `IMPORTANT — this is OBSERVABILITY TRIAGE, not an incident investigation: NO incident or alert exists and nobody has been paged. A deterministic sensor (no AI involved) read this service's exceptions and found that it records them without a stack trace, so nobody can tell which of its code raised them. Your job:
- Establish how the service raises and records its exceptions: read its code with the code tools when a repository holds it, and its exceptions with the exception tools.
- Say why they carry no stack trace: errors raised as strings or plain objects, errors created without a stack (as Go's are unless wrapped), or exceptions recorded by message rather than with the error itself.
- Recommend exactly ONE change that makes the next exception carry its stack trace, naming the file it goes in.
Cite the evidence for every factual claim. If the telemetry and the code cannot support a conclusion, say so plainly. Do not refer to "the incident" — there is none.

CLASSIFICATION — you MUST end your analysis with one line in EXACTLY this format, on its own line, with nothing after it:
Classification: <verdict>
where <verdict> is exactly one of: code-fault, user-error, expected-denial, infrastructure, unknown.
- code-fault: the code raises or records its exceptions in a way a code change should fix.
- infrastructure: the stack traces are lost outside this code (an agent, a collector, a log shipper or the SDK's configuration) and the change belongs there.
- unknown: the evidence does not support a confident verdict.
user-error and expected-denial do not apply to this finding: do not use them.`;

/*
 * The Logs product's AI section's three kinds of problem (Utils/Logs/
 * LogInsight), each framed for what is to be established: why a service
 * logs an error again and again - whose verdict decides whether its pull
 * request may open on its own - what its logs fail to say, and why one line
 * floods them. Every message reaches the triage as its pattern, never as a
 * line was logged.
 */
const LOG_ERROR_TRIAGE_FRAMING: string = `IMPORTANT — this is PREVENTIVE TRIAGE of an error log, not an incident investigation: NO incident or alert exists and nobody has been paged. A deterministic sensor (no AI involved) read this service's logs and found the error message described below logged again and again over the last hour, with the numbers it computed. The message is its pattern: every value that changes from line to line is masked (<num>, <uuid>, <url>...). Your job:
- Establish why the code logs it: find the log statement with the code tools when a repository holds it (search for the message's own words), and read the requests it was logged in with the trace and log tools.
- Say whether it is a defect in the code, a condition the code means to report (input it refuses correctly, an intentional denial - logged at the wrong level when it is not an error), or the environment (a dependency down, a timeout, a misconfiguration).
- Recommend exactly ONE next action, naming the file it is in when it is a code change.
Cite the evidence for every factual claim. If the telemetry and the code cannot support a conclusion, say so plainly. Do not refer to "the incident" — there is none. Never repeat personal data or secrets you read in a log line.

CLASSIFICATION — you MUST end your analysis with one line in EXACTLY this format, on its own line, with nothing after it:
Classification: <verdict>
where <verdict> is exactly one of: code-fault, user-error, expected-denial, infrastructure, unknown.
- code-fault: a defect in the service's code makes it fail and log this, and a code change should fix it.
- user-error: the callers send input the code refuses, correctly.
- expected-denial: an intentional check doing its job — authentication or authorization failures, plan or paywall rejections, rate limits.
- infrastructure: an environmental condition (a dependency outage, a network timeout, resource exhaustion, configuration) rather than a logic defect.
- unknown: the evidence does not support a confident verdict.
This verdict gates automation: ONLY code-fault findings may get an automatic fix pull request, so classify conservatively — when torn between code-fault and anything else, pick the other one.`;

const LOG_MISSING_TRIAGE_FRAMING: string = `IMPORTANT — this is OBSERVABILITY TRIAGE, not an incident investigation: NO incident or alert exists and nobody has been paged. A deterministic sensor (no AI involved) read this service's logs and traces and found that its logs cannot tell what happened: requests of the operation described below fail without writing a single log line, or its logs carry no trace context, so a request's logs cannot be read beside its trace. Your job:
- Establish what the code does where the logging is missing: read it with the code tools when a repository holds it, and its failed requests with the trace tools.
- Say which log record, or which wiring of its logger to OpenTelemetry, would let the next failure or request be read in its logs.
- Recommend exactly ONE logging change, naming the file it goes in.
Cite the evidence for every factual claim. If the telemetry and the code cannot support a conclusion, say so plainly. Do not refer to "the incident" — there is none.

CLASSIFICATION — you MUST end your analysis with one line in EXACTLY this format, on its own line, with nothing after it:
Classification: <verdict>
where <verdict> is exactly one of: code-fault, user-error, expected-denial, infrastructure, unknown.
- code-fault: the code lacks logging that a code change should add.
- infrastructure: the logging is set up outside this code (an agent, a collector, a log shipper, a proxy) and the change belongs there.
- unknown: the evidence does not support a confident verdict.
user-error and expected-denial do not apply to logging findings: do not use them.`;

const LOG_NOISY_TRIAGE_FRAMING: string = `IMPORTANT — this is LOG HYGIENE TRIAGE, not an incident investigation: NO incident or alert exists and nobody has been paged. A deterministic sensor (no AI involved) read a sample of this service's logs and found the message described below - below Error severity - making up a large share of its lines, with the numbers it computed. The message is its pattern: every value that changes from line to line is masked. Your job:
- Establish why the code logs it so often: find the log statement with the code tools when a repository holds it (search for the message's own words).
- Say what someone reading the logs needs of it, and whether it can be logged less - at Debug, once per batch or at an interval, or not at all - without losing that.
- Recommend exactly ONE change, naming the file it is in.
Cite the evidence for every factual claim. If the telemetry and the code cannot support a conclusion, say so plainly. Do not refer to "the incident" — there is none. Never repeat personal data or secrets you read in a log line.

CLASSIFICATION — you MUST end your analysis with one line in EXACTLY this format, on its own line, with nothing after it:
Classification: <verdict>
where <verdict> is exactly one of: code-fault, user-error, expected-denial, infrastructure, unknown.
- code-fault: the service's own code logs this line more than anyone needs, and a code change should turn it down.
- infrastructure: the line is written by a library, a framework, an agent or the platform, and the change belongs in its configuration.
- unknown: the evidence does not support a confident verdict.
user-error and expected-denial do not apply to log hygiene findings: do not use them.`;

/*
 * The Metrics product's AI section's four kinds of problem (Utils/Metrics/
 * MetricInsight), each framed for what is to be established: where the code
 * puts a value with too many values on a metric (or an id into its name),
 * why a histogram's buckets do not fit its values, where a busy service
 * would record the metrics it does not send, and which instrumentation
 * would record the request metrics a service that sends others lacks.
 */
const METRIC_CARDINALITY_TRIAGE_FRAMING: string = `IMPORTANT — this is METRICS TRIAGE, not an incident investigation: NO incident or alert exists and nobody has been paged. A deterministic sensor (no AI involved) read this service's metrics and found the metric described below recording a value with far too many values - an attribute that took thousands of values in an hour, or an id written into the metric's name - so every value is a series of its own, with the numbers it computed. Your job:
- Find where the code records this metric and sets that attribute (or builds that name): read it with the code tools when a repository holds it, and the metric with the metric tools.
- Say what the value is (an id, a full URL, a timestamp, free text) and what bounded value could take its place, if any.
- Recommend exactly ONE change, naming the file it is in.
Cite the evidence for every factual claim. If the telemetry and the code cannot support a conclusion, say so plainly. Do not refer to "the incident" — there is none.

CLASSIFICATION — you MUST end your analysis with one line in EXACTLY this format, on its own line, with nothing after it:
Classification: <verdict>
where <verdict> is exactly one of: code-fault, user-error, expected-denial, infrastructure, unknown.
- code-fault: the application's code records the value on the metric, and a code change should stop it.
- infrastructure: a library, an agent or a collector outside this code adds the value, and the change belongs there.
- unknown: the evidence does not support a confident verdict.
user-error and expected-denial do not apply to metrics findings: do not use them.`;

const METRIC_HISTOGRAM_TRIAGE_FRAMING: string = `IMPORTANT — this is METRICS TRIAGE, not an incident investigation: NO incident or alert exists and nobody has been paged. A deterministic sensor (no AI involved) read this service's metrics and found the histogram described below putting nearly all of its values in one end bucket - at or below its smallest bound, or above its largest - or recording no buckets at all, so its percentiles cannot be told apart, with the numbers it computed. Your job:
- Find where the code creates this histogram, and the view or the SDK setting that gives it its buckets: read them with the code tools when a repository holds them.
- Say why the buckets do not fit: the values are recorded in another unit than the buckets were made for (seconds against the SDKs' default millisecond buckets), or the buckets were never set for this metric.
- Recommend exactly ONE change - the bucket boundaries, or the unit - naming the file it is in.
Cite the evidence for every factual claim. If the telemetry and the code cannot support a conclusion, say so plainly. Do not refer to "the incident" — there is none.

CLASSIFICATION — you MUST end your analysis with one line in EXACTLY this format, on its own line, with nothing after it:
Classification: <verdict>
where <verdict> is exactly one of: code-fault, user-error, expected-denial, infrastructure, unknown.
- code-fault: the application's code (or its metrics setup in this repository) gives the histogram buckets that do not fit, and a code change should fix them.
- infrastructure: a library, an agent or a collector outside this code records the histogram, and the change belongs there.
- unknown: the evidence does not support a confident verdict.
user-error and expected-denial do not apply to metrics findings: do not use them.`;

const METRIC_MISSING_TRIAGE_FRAMING: string = `IMPORTANT — this is OBSERVABILITY TRIAGE, not an incident investigation: NO incident or alert exists and nobody has been paged. A deterministic sensor (no AI involved) found that the service described below sends many spans but has never sent a single metric, so nothing charts or alerts on its request rate, errors or latency over time without reading every span, with the numbers it computed. Your job:
- Establish how the service's telemetry is set up: read its OpenTelemetry setup with the code tools when a repository holds it, and its busiest operations with the trace tools.
- Say which metrics it should record first (request count, error count, request duration) and where: the framework instrumentation that would record them, or the code paths to instrument.
- Recommend exactly ONE change, naming the file it goes in.
Cite the evidence for every factual claim. If the telemetry and the code cannot support a conclusion, say so plainly. Do not refer to "the incident" — there is none.

CLASSIFICATION — you MUST end your analysis with one line in EXACTLY this format, on its own line, with nothing after it:
Classification: <verdict>
where <verdict> is exactly one of: code-fault, user-error, expected-denial, infrastructure, unknown.
- code-fault: the code sets up no metrics, and a code change should add them.
- infrastructure: the service's metrics are recorded or exported outside this code (an agent, a collector, a sidecar, a scrape that names no service), and the change belongs there.
- unknown: the evidence does not support a confident verdict.
user-error and expected-denial do not apply to observability findings: do not use them.`;

const METRIC_MISSING_REQUEST_TRIAGE_FRAMING: string = `IMPORTANT — this is OBSERVABILITY TRIAGE, not an incident investigation: NO incident or alert exists and nobody has been paged. A deterministic sensor (no AI involved) found that the service described below sends metrics, and many spans of the requests it handles, but has never sent one of the request metrics OpenTelemetry's semantic conventions name for them (such as http.server.request.duration for HTTP requests), so nothing charts or alerts on its request rate, errors or latency over time without reading every span, with the numbers it computed. Your job:
- Establish how the service's telemetry is set up: read its OpenTelemetry setup with the code tools when a repository holds it - it exports metrics already - and its busiest requests with the trace tools.
- Say which instrumentation would record its request metrics, and where: the OpenTelemetry instrumentation package for the framework that handles its requests, or the metrics of the instrumentation it already uses, turned on.
- Recommend exactly ONE change, naming the file it goes in.
Cite the evidence for every factual claim. If the telemetry and the code cannot support a conclusion, say so plainly. Do not refer to "the incident" — there is none.

CLASSIFICATION — you MUST end your analysis with one line in EXACTLY this format, on its own line, with nothing after it:
Classification: <verdict>
where <verdict> is exactly one of: code-fault, user-error, expected-denial, infrastructure, unknown.
- code-fault: the code's instrumentation records no request metrics, and a code change should add them.
- infrastructure: the service's request metrics are, or belong, outside this code (a collector's span metrics, an agent, a sidecar, a proxy in front of it), and the change belongs there.
- unknown: the evidence does not support a confident verdict.
user-error and expected-denial do not apply to observability findings: do not use them.`;

const LLM_BAD_ANSWER_TRIAGE_FRAMING: string = `IMPORTANT — this is AI APP QUALITY TRIAGE, not an incident investigation: NO incident or alert exists and nobody has been paged. A deterministic sensor (no AI involved) read aggregate OpenTelemetry gen_ai.* span counts for this service and found a sharp jump in bad AI answers (failed calls, refusals, cut-off token limits, empty answers, or failing evaluations) compared with its prior baseline. Your job:
- Identify what changed (recent deploy, prompt/model/parameter update, provider error rate, or max_tokens limit) using aggregate telemetry, recent changes, and code tools when a repository is connected.
- Respect user privacy strictly: rely on aggregate counts, finish reasons, error types, model names, and code — never quote raw end-user prompts, completions, or PII.
- Recommend ONE concrete engineering action (e.g., raise max_tokens, pin/roll back the model or prompt template, fix upstream retries/guardrails).
Cite the evidence for every factual claim. If the telemetry and code cannot support a conclusion, say so plainly. Do not refer to "the incident" — there is none.

CLASSIFICATION — you MUST end your analysis with one line in EXACTLY this format, on its own line, with nothing after it:
Classification: <verdict>
where <verdict> is exactly one of: code-fault, user-error, expected-denial, infrastructure, unknown.
- code-fault: the application's prompt, model configuration, max_tokens limit, tool schema, or response handling caused the bad answers.
- infrastructure: the upstream LLM provider, rate limit, gateway, or network outage caused the bad answers.
- expected-denial: safety/content-filter refusals are expected policy enforcement on disallowed inputs.
- user-error: callers sent malformed or invalid requests.
- unknown: the evidence does not support a confident verdict.`;

const LLM_TOOL_LOOP_TRIAGE_FRAMING: string = `IMPORTANT — this is AI AGENT RELIABILITY TRIAGE, not an incident investigation: NO incident or alert exists and nobody has been paged. A deterministic sensor (no AI involved) found an AI agent service exhibiting repeated identical tool calls in conversations and/or a sharp spike in turns per conversation compared with its baseline. Your job:
- Identify why the agent is looping on the named tool or running excessive turns (missing stop condition, unclear tool error response, missing max-iterations cap, or prompt/tool-schema regression) using aggregate traces, recent deploys, and code tools when a repository is connected.
- Respect user privacy strictly: rely on tool names, aggregate counts, redacted signature hashes, and code — never quote raw user prompts, completions, or raw tool arguments.
- Recommend ONE concrete engineering fix (e.g., add a per-conversation tool-call dedupe/circuit breaker, cap agent iterations, or fix the looping tool's error/schema handling).
Cite the evidence for every factual claim. If the telemetry and code cannot support a conclusion, say so plainly. Do not refer to "the incident" — there is none.

CLASSIFICATION — you MUST end your analysis with one line in EXACTLY this format, on its own line, with nothing after it:
Classification: <verdict>
where <verdict> is exactly one of: code-fault, user-error, expected-denial, infrastructure, unknown.
- code-fault: the agent loop, tool handler, prompt, or missing iteration/circuit-breaker guard in application code caused the loop.
- infrastructure: an external dependency or tool backend failure caused repeated retries.
- unknown: the evidence does not support a confident verdict.`;

const LLM_COST_REGRESSION_TRIAGE_FRAMING: string = `IMPORTANT — this is AI APP COST TRIAGE, not an incident investigation: NO incident or alert exists and nobody has been paged. A deterministic sensor (no AI involved) found a sharp increase in average LLM tokens or USD cost per call or per conversation compared with this service's baseline (or following a recent deploy). Your job:
- Identify what drove the token or USD jump (prompt/context bloat, missing prompt caching, higher-priced model switch, unbounded history replay, or extra agent turns) using aggregate telemetry, recent deploys, and code tools when a repository is connected.
- Respect user privacy strictly: rely on aggregate token/cost metrics, model/operation names, deploy metadata, and code — never quote raw user prompts, completions, or PII.
- Recommend ONE concrete engineering fix to bring cost/tokens back to baseline.
Cite the evidence for every factual claim. If the telemetry and code cannot support a conclusion, say so plainly. Do not refer to "the incident" — there is none.

CLASSIFICATION — you MUST end your analysis with one line in EXACTLY this format, on its own line, with nothing after it:
Classification: <verdict>
where <verdict> is exactly one of: code-fault, user-error, expected-denial, infrastructure, unknown.
- code-fault: a prompt, context-window, model selection, caching, or agent-loop change in application code drove the cost/token increase.
- infrastructure: provider pricing, gateway routing, or upstream retries outside application code drove the increase.
- unknown: the evidence does not support a confident verdict.`;

const RUM_FRUSTRATION_TRIAGE_FRAMING: string = `IMPORTANT — this is PREVENTIVE UX TRIAGE, not an incident investigation: NO incident or alert exists and nobody has been paged. A deterministic sensor (no AI involved) detected a user frustration spike (rage clicks, dead clicks, error clicks, refresh rage, or custom frustration signals) on a RUM application route against its 24-hour baseline. Your job:
- Correlate the frustration spike with browser exceptions, failed or slow backend API calls, recent deploys/releases, and affected routes using the read-only telemetry and RUM tools.
- Identify the likely UI interaction or backend failure causing users to rage-click, dead-click, or hit error clicks.
- Suggest concrete, specific frontend/backend remediation steps (e.g., fix broken handler, resolve failing API endpoint, revert bad release).
Cite the evidence for every factual claim. Do not refer to "the incident" — there is none.

CLASSIFICATION — you MUST end your analysis with one line in EXACTLY this format, on its own line, with nothing after it:
Classification: <verdict>
where <verdict> is exactly one of: code-fault, user-error, expected-denial, infrastructure, unknown.`;

const RUM_WEB_VITALS_TRIAGE_FRAMING: string = `IMPORTANT — this is PREVENTIVE UX TRIAGE, not an incident investigation: NO incident or alert exists and nobody has been paged. A deterministic sensor (no AI involved) detected a Core Web Vitals p75 regression (LCP, INP, or CLS) on a RUM application or route against its prior baseline. Your job:
- Check the application's web vitals, backend API latency (TTFB/traces), recent deploys/releases, and route breakdown using the read-only telemetry and RUM tools.
- Distinguish frontend rendering/layout/main-thread regressions (large assets, blocking scripts, layout shifts) from backend API latency regressions.
- Suggest concrete, specific steps to restore Core Web Vitals to Good.
Cite the evidence for every factual claim. Do not refer to "the incident" — there is none.

CLASSIFICATION — you MUST end your analysis with one line in EXACTLY this format, on its own line, with nothing after it:
Classification: <verdict>
where <verdict> is exactly one of: code-fault, user-error, expected-denial, infrastructure, unknown.`;

const PRODUCT_FUNNEL_DROP_TRIAGE_FRAMING: string = `IMPORTANT — this is PREVENTIVE UX TRIAGE, not an incident investigation: NO incident or alert exists and nobody has been paged. A deterministic sensor (no AI involved) detected a sharp conversion drop at a step of a product analytics funnel, with deterministic correlation against client errors, browser network latency/errors, and recent releases. Your job:
- Inspect the correlated client errors, failing/slow backend endpoints, and recent deploys/releases around the drop window using the read-only telemetry and RUM tools.
- Determine whether the funnel drop is caused by a product/code bug, a broken API dependency, or a non-bug traffic shift.
- Suggest concrete next steps to restore step conversion.
Cite the evidence for every factual claim. Do not refer to "the incident" — there is none.

CLASSIFICATION — you MUST end your analysis with one line in EXACTLY this format, on its own line, with nothing after it:
Classification: <verdict>
where <verdict> is exactly one of: code-fault, user-error, expected-denial, infrastructure, unknown.`;

// The framing an insight's triage is given, by what kind of finding it is.
const TRIAGE_FRAMING_BY_TYPE: Partial<Record<AIInsightType, string>> = {
  [AIInsightType.ProfileHotspot]: PROFILE_TRIAGE_FRAMING,
  [AIInsightType.TraceSlowOperation]: TRACE_SLOW_TRIAGE_FRAMING,
  [AIInsightType.TraceFailingOperation]: TRACE_FAILING_TRIAGE_FRAMING,
  [AIInsightType.TraceMissingTracing]: TRACE_TRACING_TRIAGE_FRAMING,
  [AIInsightType.ExceptionMissingStackTrace]:
    EXCEPTION_STACK_TRACE_TRIAGE_FRAMING,
  [AIInsightType.LogErrorPattern]: LOG_ERROR_TRIAGE_FRAMING,
  [AIInsightType.LogMissingLogging]: LOG_MISSING_TRIAGE_FRAMING,
  [AIInsightType.LogNoisyPattern]: LOG_NOISY_TRIAGE_FRAMING,
  [AIInsightType.MetricHighCardinality]: METRIC_CARDINALITY_TRIAGE_FRAMING,
  [AIInsightType.MetricHistogramBuckets]: METRIC_HISTOGRAM_TRIAGE_FRAMING,
  [AIInsightType.MetricMissingMetrics]: METRIC_MISSING_TRIAGE_FRAMING,
  [AIInsightType.MetricMissingRequestMetrics]:
    METRIC_MISSING_REQUEST_TRIAGE_FRAMING,
  [AIInsightType.LlmBadAnswerSpike]: LLM_BAD_ANSWER_TRIAGE_FRAMING,
  [AIInsightType.LlmToolLoop]: LLM_TOOL_LOOP_TRIAGE_FRAMING,
  [AIInsightType.LlmCostRegression]: LLM_COST_REGRESSION_TRIAGE_FRAMING,
  [AIInsightType.RumFrustrationSpike]: RUM_FRUSTRATION_TRIAGE_FRAMING,
  [AIInsightType.RumWebVitalsRegression]: RUM_WEB_VITALS_TRIAGE_FRAMING,
  [AIInsightType.ProductFunnelDrop]: PRODUCT_FUNNEL_DROP_TRIAGE_FRAMING,
};

export default class InsightTriageRunner {
  /*
   * Execute a claimed triage run: load the insight, build its description
   * and hand it to the shared engine. Called by AIInvestigationQueue
   * after a successful claim. Never throws — failures are handed to the
   * queue's retry policy so a claimed run is always finalized or requeued.
   */
  @CaptureSpan()
  public static async executeTriage(data: {
    aiRunId: ObjectID;
    projectId: ObjectID;
    sentinelInsightId: ObjectID;
    attemptCount: number;
  }): Promise<void> {
    const { aiRunId, projectId, sentinelInsightId, attemptCount } = data;

    let contextSummary: string;
    let insight: AIInsight | null = null;
    let scope: TelemetryAiTriageScope | null = null;
    let codeOwnersRouting: CodeOwnersTriageRouting | null = null;
    /*
     * Who reads the triage: everyone who may see the insight - who may read
     * the service it is about, or the whole project for an insight about
     * none (#9612). Every tool reads only what all of them may read: as
     * nobody in particular may, beside the insight's own service. A triage
     * that cannot tell who reads it is retried.
     */
    let readAudience: ReadAudience;
    try {
      insight = await AIInsightService.findOneById({
        id: sentinelInsightId,
        select: {
          _id: true,
          projectId: true,
          insightType: true,
          severity: true,
          title: true,
          detailMarkdown: true,
          evidence: true,
          serviceName: true,
          telemetryServiceId: true,
          traceId: true,
          telemetryExceptionId: true,
          metricName: true,
          firstSeenAt: true,
          lastSeenAt: true,
          occurrenceCount: true,
        },
        props: { isRoot: true },
      });

      if (!insight) {
        throw new Error(
          "AI insight not found — it may have been deleted after the triage run was enqueued.",
        );
      }

      readAudience = await ReadAudienceReader.forSubject({
        projectId,
        aiInsightId: sentinelInsightId,
      });

      scope = await InsightTriageRunner.getTelemetryAiScope({
        insight,
        projectId,
        aiRunId,
      });

      // Best-effort CODEOWNERS routing context (strictly within readAudience and repository allowance).
      try {
        codeOwnersRouting = await CodeOwnersTriageContext.resolveForInsight({
          projectId,
          insight,
          props: ReadAudiencePermission.getReadProps(readAudience),
          codeRepositoryAllowance: scope?.codeRepositoryAllowance,
        });
      } catch (codeOwnersError) {
        logger.debug(
          `AI insights: could not resolve CODEOWNERS for insight ${sentinelInsightId.toString()}: ${codeOwnersError}`,
        );
      }

      contextSummary = this.buildInsightSummary(insight, codeOwnersRouting);
    } catch (error) {
      /*
       * Context assembly failed — the run is claimed, so hand it to the
       * retry policy rather than leaving it Running until the sweeper.
       */
      await AIInvestigationQueue.failOrRequeue({
        aiRunId,
        projectId,
        attemptCount,
        errorMessage: `Failed to build insight context: ${
          error instanceof Error ? error.message : String(error)
        }`,
        isPermanent: false,
      });
      return;
    }

    try {
      await AIInvestigationEngine.executeRun({
        aiRunId,
        projectId,
        attemptCount,
        request: {
          feature: AI_INSIGHT_TRIAGE_FEATURE,
          contextSummary,
          // Everyone who may see the insight reads its triage (#9612).
          readAudience,
          ...(scope
            ? {
                codeRepositoryAllowance: scope.codeRepositoryAllowance,
                ...(scope.extraTools.length > 0
                  ? { extraTools: scope.extraTools }
                  : {}),
                ...(scope.additionalInstructions
                  ? { additionalInstructions: scope.additionalInstructions }
                  : {}),
              }
            : {}),
          postAnalysis: async (postData: {
            analysisMarkdown: string;
            confidence: ConfidenceSignal;
            result: ObservabilityAssistantResult;
          }): Promise<void> => {
            const classification: ExceptionAIClassification =
              this.parseClassification(postData.analysisMarkdown);

            /*
             * The quiet inbox — the summary and verdict land on the insight
             * row: no feed items, no workspace notification, no owner/on-call
             * ping, no metrics, and no instrumentation-task trigger. Insights
             * never page and never enter the notification pipeline
             * (Preventive-lane rule); the summary waits on the Insights page
             * until a human looks.
             */
            await AIInsightService.updateOneById({
              id: sentinelInsightId,
              data: {
                triageSummaryMarkdown: postData.analysisMarkdown,
                triageCompletedAt: OneUptimeDate.getCurrentDate(),
                classification: classification,
                ...(codeOwnersRouting
                  ? {
                      evidence: {
                        ...(insight!.evidence || {}),
                        codeOwners:
                          toInsightCodeOwnersEvidence(codeOwnersRouting),
                      },
                    }
                  : {}),
              },
              props: { isRoot: true },
            });

            logger.debug(
              `AI insights: triage summary posted for insight ${sentinelInsightId.toString()} (run ${aiRunId.toString()}, classification=${classification}, confident=${postData.confidence.confident} via ${postData.confidence.source}).`,
            );

            /*
             * Verdict-driven follow-through. Best-effort by design: the
             * triage summary is already posted, and a failure here must not
             * fail the triage run itself.
             */
            try {
              await this.actOnClassification({
                insight: insight!,
                classification: classification,
              });
            } catch (error) {
              logger.error(
                `AI insights: post-triage action failed for insight ${sentinelInsightId.toString()} (verdict ${classification}): ${error}`,
              );
            }
          },
        },
      });
    } finally {
      await scope?.close?.();
    }
  }

  /*
   * What a telemetry lane's problem may be investigated with: the code
   * repositories and MCP servers its lane's AI rules allow for it
   * (Types/AI/TelemetryAi). Null for every other insight - triaged as it
   * always was - and for a kind a lane shares with AI Insights while the
   * lane's switch is off (AI Insights' then). Rules that cannot be read
   * allow nothing beyond OneUptime's own data.
   */
  private static async getTelemetryAiScope(data: {
    insight: AIInsight;
    projectId: ObjectID;
    aiRunId: ObjectID;
  }): Promise<TelemetryAiTriageScope | null> {
    if (!getTelemetryAiLaneOfInsightType(data.insight.insightType)) {
      return null;
    }

    const project: Project | null = await ProjectService.findOneById({
      id: data.projectId,
      select: TELEMETRY_AI_PROJECT_SELECT,
      props: { isRoot: true },
    });

    if (
      project &&
      !TelemetryAiRules.getLaneWorkingOn(data.insight.insightType, project)
    ) {
      return null;
    }

    const work: TelemetryAiWork | null = project
      ? await TelemetryAiRules.decideForInsight({
          insight: data.insight,
          project,
        })
      : null;

    if (!work || work.skip !== null) {
      return {
        codeRepositoryAllowance: NO_CODE_REPOSITORY,
        extraTools: [],
      };
    }

    const extraTools: Array<ObservabilityAssistantExtraTool> = [];
    const outputPager: ToolOutputPager = new ToolOutputPager();
    const mcpToolkit: McpRunToolkit | null =
      await McpInvestigationTools.forTelemetryProblem({
        projectId: data.projectId,
        insightId: data.insight.id!,
        aiRunId: data.aiRunId,
        outputPager,
        allowance: work.mcpServers,
      });

    if (mcpToolkit) {
      extraTools.push(...mcpToolkit.buildTools(), outputPager.buildReadTool());
    }

    return {
      codeRepositoryAllowance: work.investigationRepositories,
      extraTools,
      ...(mcpToolkit
        ? {
            additionalInstructions: mcpToolkit.buildPersonaAddendum(),
            close: async (): Promise<void> => {
              await mcpToolkit.close();
            },
          }
        : {}),
    };
  }

  /*
   * Parse the mandatory trailing "Classification: <verdict>" line out of
   * the triage analysis. The LAST match wins (the model may discuss the
   * taxonomy earlier in its reasoning). Anything unparseable is Unknown —
   * and Unknown never routes a fix, so a malformed answer fails closed.
   */
  public static parseClassification(
    analysisMarkdown: string,
  ): ExceptionAIClassification {
    const values: Array<string> = findLabelledValues({
      text: analysisMarkdown || "",
      label: "classification",
      value: CLASSIFICATION_VALUE,
    });

    const last: string | undefined = values[values.length - 1];

    if (!last) {
      return ExceptionAIClassification.Unknown;
    }

    return last.toLowerCase() as ExceptionAIClassification;
  }

  /*
   * Act on the triage verdict:
   *
   * 1. Stamp the verdict onto the exception group row (aiClassification)
   *    so the exceptions list can filter on it and the fix lane can skip
   *    known-non-defects without re-triaging, and PROMOTE it into the
   *    platform-wide errorClass when nothing better has claimed that field
   *    yet (see below).
   * 2. code-fault → route the automatic fix (InsightFixRouting owns every
   *    gate: enableAi, enableInsightFixTasks, budget, readiness, dedupe)
   *    and flip the insight to FixOpened when a run was queued.
   * 3. expected-denial → optionally auto-archive the exception group when
   *    the project opted in (autoArchiveNonActionableExceptions). Only
   *    expected denials are archived — user errors and infrastructure
   *    conditions stay visible for a human to judge.
   */
  private static async actOnClassification(data: {
    insight: AIInsight;
    classification: ExceptionAIClassification;
  }): Promise<void> {
    const { insight, classification } = data;

    if (!insight.id || !insight.projectId) {
      return;
    }

    /*
     * The verdict stamp on the exception group is metadata and always
     * lands; the AUTOMATION below (fix PR, auto-archive) additionally
     * requires that no human closed the insight while the triage run sat
     * in the queue or executed. The `insight` object is a snapshot from
     * claim time — minutes to half an hour old — so the status MUST be
     * re-read here: an insight a human Dismissed or Resolved in the
     * meantime gets no PR and keeps its terminal status.
     */
    if (insight.telemetryExceptionId) {
      /*
       * aiClassification is the AUDIT RECORD of what the LLM said and is
       * written unconditionally — it must stay readable even when a
       * stronger source owns errorClass, so a human comparing the two can
       * see where the model disagreed.
       */
      await TelemetryExceptionService.updateOneById({
        id: insight.telemetryExceptionId,
        data: {
          aiClassification: classification,
        },
        props: { isRoot: true },
      });

      /*
       * errorClass is the ACTED-ON field (Issues scope, emit-path
       * suppression, fix routing), and its precedence is
       * declared > manual > ai > default. A class the throwing code
       * declared for itself is a site-level statement by a developer, and
       * 'manual' is a human's verdict on this exact group; a probabilistic
       * LLM answer outranks neither. So the promotion is guarded on the
       * source still being 'default' — nobody has classified this group.
       *
       * The guard is a WHERE clause rather than a read-then-write: the
       * triage run has been in flight for minutes, so a 'declared' event
       * ingesting or a human reclassifying between a read and this write
       * is a real race, and a conditional UPDATE cannot clobber either.
       * (Same conditional-flip idiom as the ActionRequired -> FixOpened
       * write below.)
       */
      try {
        const promotedRowCount: number =
          await TelemetryExceptionService.updateOneBy({
            query: {
              _id: insight.telemetryExceptionId.toString(),
              errorClassSource: "default",
            },
            data: {
              errorClass: classification,
              errorClassSource: "ai",
            },
            props: { isRoot: true },
          });

        if (promotedRowCount === 0) {
          logger.debug(
            `AI insights: kept the existing error class on exception ${insight.telemetryExceptionId.toString()} — a declared or manual classification outranks the AI verdict ${classification}.`,
          );
        }
      } catch (err) {
        /*
         * Non-fatal on purpose. This is a secondary, self-healing write: the
         * audit record above already landed, and live traffic re-stamps
         * errorClass from the declared class on the group's next occurrence.
         *
         * The auto-archive decision below IS user-visible and irreversible by
         * comparison, so it must not be lost to a failure here. Without this
         * guard the two are coupled only by statement order, which is exactly
         * the kind of coupling nobody notices until an incident.
         */
        logger.warn(
          `AI insights: could not promote the error class on exception ${insight.telemetryExceptionId.toString()}: ${
            err instanceof Error ? err.message : String(err)
          }`,
        );
      }
    }

    const currentInsight: AIInsight | null = await AIInsightService.findOneById(
      {
        id: insight.id,
        select: {
          _id: true,
          status: true,
        },
        props: { isRoot: true },
      },
    );

    if (
      !currentInsight ||
      (currentInsight.status &&
        AIInsightStatusHelper.isTerminalStatus(currentInsight.status))
    ) {
      logger.debug(
        `AI insights: skipping post-triage automation for insight ${insight.id.toString()} — insight is ${currentInsight?.status || "deleted"}.`,
      );
      return;
    }

    const project: Project | null = await ProjectService.findOneById({
      id: insight.projectId,
      select: {
        ...TELEMETRY_AI_PROJECT_SELECT,
        enableInsightFixTasks: true,
        autoArchiveNonActionableExceptions: true,
      },
      props: { isRoot: true },
    });

    if (!project) {
      return;
    }

    /*
     * TraceLatencyRegression and DeployRegression insights are fix-routed
     * DETERMINISTICALLY at scan time (see InsightScanner.routeNewInsight);
     * routing them again here would duplicate the run/rollback/comment. The
     * verdict gate applies to exception insights only. A telemetry lane's own
     * kinds are fixed by the lane's rules; a kind shared with AI Insights
     * (new and spiking exceptions) yields to the lane's fix rules only while
     * the lane's fix switch is on.
     */
    const insightLane: TelemetryAiLane | null = getTelemetryAiLaneOfInsightType(
      insight.insightType,
    );
    const isFixedByTelemetryLane: boolean = Boolean(
      insightLane &&
        (TelemetryAiRules.isFixOn(project, insightLane) ||
          !(
            TELEMETRY_AI_LANES[insightLane].sharedWithAiInsightsInsightTypes ||
            []
          ).includes(insight.insightType as AIInsightType)),
    );
    const isVerdictGatedInsight: boolean =
      insight.insightType !== AIInsightType.TraceLatencyRegression &&
      insight.insightType !== AIInsightType.DeployRegression &&
      !isFixedByTelemetryLane;

    if (classification === ExceptionAIClassification.CodeFault) {
      void McpEventBroadcaster.publishCodeFaultInsight({
        projectId: insight.projectId,
        insightId: insight.id,
        ...(insight.insightType ? { insightType: insight.insightType } : {}),
        ...(insight.severity ? { severity: insight.severity } : {}),
        ...(insight.telemetryServiceId
          ? { serviceId: insight.telemetryServiceId }
          : {}),
        ...(insight.serviceName ? { serviceName: insight.serviceName } : {}),
        ...(insight.title ? { title: insight.title } : {}),
        ...(insight.telemetryExceptionId
          ? { telemetryExceptionId: insight.telemetryExceptionId }
          : {}),
        ...(insight.traceId ? { traceId: insight.traceId } : {}),
        ...(insight.occurrenceCount !== undefined
          ? { occurrenceCount: insight.occurrenceCount }
          : {}),
      });
    }

    if (
      classification === ExceptionAIClassification.CodeFault &&
      isVerdictGatedInsight
    ) {
      const fixResult: InsightFixRoutingResult =
        await InsightFixRouting.routeInsightFix({
          insight: insight,
          project: project,
        });

      if (fixResult.fixAiRunId) {
        /*
         * Conditional flip: only a still-ActionRequired insight moves to
         * FixOpened, so a dismissal landing between the status re-read
         * above and this write can never be clobbered.
         */
        await AIInsightService.updateOneBy({
          query: {
            _id: insight.id.toString(),
            status: AIInsightStatus.ActionRequired,
          },
          data: {
            status: AIInsightStatus.FixOpened,
            fixAiRunId: fixResult.fixAiRunId,
          },
          props: { isRoot: true },
        });
      }

      return;
    }

    if (
      classification === ExceptionAIClassification.ExpectedDenial &&
      project.autoArchiveNonActionableExceptions === true &&
      insight.telemetryExceptionId
    ) {
      await TelemetryExceptionService.updateOneById({
        id: insight.telemetryExceptionId,
        data: {
          isArchived: true,
          markedAsArchivedAt: OneUptimeDate.getCurrentDate(),
        },
        props: { isRoot: true },
      });

      logger.debug(
        `AI insights: auto-archived exception ${insight.telemetryExceptionId.toString()} (expected-denial verdict, project opted in).`,
      );
    }
  }

  // Build the compact insight record that seeds the triage.
  private static buildInsightSummary(
    insight: AIInsight,
    codeOwnersRouting?: CodeOwnersTriageRouting | null | undefined,
  ): string {
    const lines: Array<string> = [];

    lines.push(
      TRIAGE_FRAMING_BY_TYPE[insight.insightType as AIInsightType] ||
        PREVENTIVE_TRIAGE_FRAMING,
    );
    lines.push("");
    lines.push("# Insight finding");
    lines.push(`Finding type: ${insight.insightType || "N/A"}`);
    lines.push(`Title: ${insight.title || "N/A"}`);
    lines.push(`Severity: ${insight.severity || "N/A"}`);

    if (insight.serviceName) {
      lines.push(`Attributed service: ${insight.serviceName}`);
    }
    if (insight.metricName) {
      lines.push(`Metric: ${insight.metricName}`);
    }
    if (insight.traceId) {
      lines.push(`Representative trace id: ${insight.traceId}`);
    }
    if (insight.firstSeenAt) {
      lines.push(
        `First seen: ${OneUptimeDate.getDateAsFormattedString(insight.firstSeenAt)}`,
      );
    }
    if (insight.lastSeenAt) {
      lines.push(
        `Last seen: ${OneUptimeDate.getDateAsFormattedString(insight.lastSeenAt)}`,
      );
    }
    if (insight.occurrenceCount) {
      lines.push(`Times detected: ${insight.occurrenceCount}`);
    }

    if (insight.detailMarkdown) {
      lines.push("");
      lines.push(
        "## Detector's evidence (deterministic, computed at detect time)",
      );
      lines.push(insight.detailMarkdown);
    }

    const renderedEvidence: string = this.renderEvidence(insight.evidence);
    if (renderedEvidence) {
      lines.push("");
      lines.push("## Raw evidence values");
      lines.push(renderedEvidence);
    }

    if (codeOwnersRouting) {
      const codeOwnersSection: string =
        formatCodeOwnersForTriageContext(codeOwnersRouting);

      if (codeOwnersSection) {
        lines.push("");
        lines.push(codeOwnersSection);
      }
    }

    /*
     * Detector detailMarkdown and evidence quote raw exception messages —
     * sweep secrets/PII before the text reaches the LLM provider. (The
     * chat/investigation toolbox path already redacts its tool results;
     * this closes the same gap for the detector-supplied context.)
     */
    return ToolResultSerializer.redact(lines.join("\n")).text;
  }

  /*
   * Render the stored evidence JSON compactly: one line per populated
   * section, values verbatim (the numbers ARE the evidence), capped so a
   * large span-tree finding cannot flood the prompt.
   */
  private static renderEvidence(
    evidence: AIInsightEvidence | undefined,
  ): string {
    if (!evidence) {
      return "";
    }

    const lines: Array<string> = [];

    const sections: Array<keyof AIInsightEvidence> = [
      "exception",
      "logSpike",
      "latency",
      "metricDrift",
      "deployRegression",
      "profile",
      "trace",
      "exceptionStackTrace",
      "log",
      "metric",
      "llmBadAnswer",
      "llmToolLoop",
      "llmCostRegression",
      "rumFrustration",
      "rumWebVitals",
      "productFunnel",
      "codeOwners",
      "correlation",
    ];

    for (const section of sections) {
      const value: AIInsightEvidence[keyof AIInsightEvidence] =
        evidence[section];

      if (!value) {
        continue;
      }

      let rendered: string;
      try {
        rendered = JSON.stringify(value);
      } catch {
        continue;
      }

      if (rendered.length > MAX_RENDERED_EVIDENCE_CHARS) {
        rendered = `${rendered.substring(0, MAX_RENDERED_EVIDENCE_CHARS)}… (truncated)`;
      }

      lines.push(`- ${section}: ${rendered}`);
    }

    return lines.join("\n");
  }
}
