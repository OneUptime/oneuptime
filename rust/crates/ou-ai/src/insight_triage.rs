//! The triage of an AI insight (Node's `InsightTriage` and `InsightTriageRunner`, #14462): a
//! run nobody waits for reads what a detector found, says what it most likely comes from and
//! what to do first, and ends with a verdict - a fault in the code, a wrong input, a check
//! doing its job, the environment, or unknown.
//!
//! - It runs on the investigation queue, behind the investigations a paged person waits for
//!   ([`crate::run_queue`]), and only reads this project's telemetry and records.
//! - Its report and its verdict are kept on the insight, and the verdict on the exception the
//!   insight is about. An expected refusal's exception is archived when the project asked so.
//! - A triage that did not finish is tried again from the insight's page.
//! - It is told who owns the finding's files, as their repository's CODEOWNERS file says, and
//!   the insight keeps them.
//!
//! - A new one starts by itself: for what AI Insights looks for, and for what a telemetry
//!   product's own AI looks for, as that product's AI rules say ([`start_waiting_triages`]) -
//!   and whenever the pull request the product's rules open on their own waits for its verdict.
//!
//! The pull requests that wait for the verdict open on their own once it is in: a product's
//! ([`crate::code_fix::telemetry_ai_routing`]) and AI Insights' own code faults'
//! ([`crate::code_fix::insight_fix_routing`]), on the scan after it.

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use axum::extract::State;
use axum::http::HeaderMap;
use axum::Json;
use chrono::{DateTime, Duration, Utc};
use ou_code_host::allowance::EVERY_CODE_REPOSITORY;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{find_table, InteractionProps, PgService};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::ai_rules::{
    telemetry_rules, telemetry_work, InvestigationAllowance, RuleFix, RuleService, TelemetryRule,
};
use crate::code_task::file_owners::{owners_of_files, FileOwners, OwnersAsk, TRIAGE_WAITS};
use crate::code_task::normalize_path;
use crate::code_task::present::utf16_prefix;
use crate::code_task::stack_repository::{candidate_paths, merge_candidate_paths};
use crate::insight_scan::about::{kind_in_words, SERVICE};
use crate::insight_scan::correlator::is_duplicate_fix_suppressed;
use crate::insight_scan::impact_priority::{compare_impact_priority, score_persisted_insight};
use crate::insight_scan::turns::{turn_of_finding, StillFound};
use crate::investigation_card::{database, AiRunRefusal, CardError, AI_OFF};
use crate::investigation_engine::formatted_date;
use crate::investigation_report::{did_not_finish, TERMINAL_RUN_STATUSES};
use crate::investigation_start::InvestigationStarter;
use crate::pipelines::{accessible_insight, authenticate_user, AiState};
use crate::redaction::ToolResultSerializer;
use crate::run_queue::{send_to_workers, QueuedAiRun, INSUFFICIENT_AI_BALANCE, PROVIDER_MISSING};
use crate::run_readers::RunReaders;
use crate::telemetry_ai::lanes::{FixVerdict, TelemetryAiLane};

/// What a triage is told it is (`PREVENTIVE_TRIAGE_FRAMING`).
const FRAMING: &str = "IMPORTANT — this is PREVENTIVE TRIAGE, not an incident investigation: NO incident or alert exists and nobody has been paged. A deterministic statistical sensor (no AI involved) watched this project's telemetry and filed the finding described below, with the evidence it computed. Your job:
- Establish the most likely root cause of the finding.
- Estimate the blast radius: which services/users/operations are affected, and how badly.
- Recommend exactly ONE next action (the single most useful thing an engineer should do first).
Cite the evidence for every factual claim. If the telemetry cannot support a conclusion, say so plainly. Do not refer to \"the incident\" — there is none.

CLASSIFICATION — you MUST end your analysis with one line in EXACTLY this format, on its own line, with nothing after it:
Classification: <verdict>
where <verdict> is exactly one of: code-fault, user-error, expected-denial, infrastructure, unknown.
- code-fault: a defect in the monitored code that a code change should fix.
- user-error: an expected consequence of invalid end-user input (bad parameters, malformed values, garbage in a URL). The code rejected it correctly; the input was wrong.
- expected-denial: an intentional check doing its job — authentication/authorization failures, plan or paywall rejections, rate limits, or security scanners/fuzzers tripping validation on purpose-built probes.
- infrastructure: an environmental condition (network timeout, connection reset, resource exhaustion, dependency outage) rather than a logic defect.
- unknown: the evidence does not support a confident verdict.
This verdict gates automation: ONLY code-fault findings may get an automatic fix pull request, so classify conservatively — when torn between code-fault and anything else, pick the other one.";

/// What the triage of a service whose exceptions carry no stack trace is told it is
/// (`EXCEPTION_STACK_TRACE_TRIAGE_FRAMING`).
const EXCEPTION_STACK_TRACE_FRAMING: &str = "IMPORTANT — this is OBSERVABILITY TRIAGE, not an incident investigation: NO incident or alert exists and nobody has been paged. A deterministic sensor (no AI involved) read this service's exceptions and found that it records them without a stack trace, so nobody can tell which of its code raised them. Your job:
- Establish how the service raises and records its exceptions: read its code with the code tools when a repository holds it, and its exceptions with the exception tools.
- Say why they carry no stack trace: errors raised as strings or plain objects, errors created without a stack (as Go's are unless wrapped), or exceptions recorded by message rather than with the error itself.
- Recommend exactly ONE change that makes the next exception carry its stack trace, naming the file it goes in.
Cite the evidence for every factual claim. If the telemetry and the code cannot support a conclusion, say so plainly. Do not refer to \"the incident\" — there is none.

CLASSIFICATION — you MUST end your analysis with one line in EXACTLY this format, on its own line, with nothing after it:
Classification: <verdict>
where <verdict> is exactly one of: code-fault, user-error, expected-denial, infrastructure, unknown.
- code-fault: the code raises or records its exceptions in a way a code change should fix.
- infrastructure: the stack traces are lost outside this code (an agent, a collector, a log shipper or the SDK's configuration) and the change belongs there.
- unknown: the evidence does not support a confident verdict.
user-error and expected-denial do not apply to this finding: do not use them.";

/// What the triage of slow code in a service's profiles is told it is
/// (`PROFILE_TRIAGE_FRAMING`).
const PROFILE_FRAMING: &str = "IMPORTANT — this is PERFORMANCE TRIAGE, not an incident investigation: NO incident or alert exists and nobody has been paged. A deterministic sensor (no AI involved) read this service's continuous profiles and found the function described below - part of the application's own code - taking a large or growing share of the service's time, with the numbers it computed. Your job:
- Establish why that function costs that much: read its code with the code tools when a repository holds it, and its callers and callees with the profile tools.
- Say whether the cost is avoidable (repeated or unnecessary work, an expensive call inside a loop, a missing cache, a slow algorithm, contention) or inherent to what the service does.
- Recommend exactly ONE change most likely to win the time back, naming the file it is in.
Cite the evidence for every factual claim. If the telemetry and the code cannot support a conclusion, say so plainly. Do not refer to \"the incident\" — there is none.

CLASSIFICATION — you MUST end your analysis with one line in EXACTLY this format, on its own line, with nothing after it:
Classification: <verdict>
where <verdict> is exactly one of: code-fault, user-error, expected-denial, infrastructure, unknown.
- code-fault: the application's code does avoidable work that a code change should remove.
- infrastructure: the cost comes from the environment (CPU limits or throttling, garbage collector or runtime settings, a slow dependency) rather than the code.
- unknown: the evidence does not support a confident verdict.
user-error and expected-denial do not apply to performance findings: do not use them.";

/// What the triage of a slow operation in a service's traces is told it is
/// (`TRACE_SLOW_TRIAGE_FRAMING`).
const TRACE_SLOW_FRAMING: &str = "IMPORTANT — this is PERFORMANCE TRIAGE, not an incident investigation: NO incident or alert exists and nobody has been paged. A deterministic sensor (no AI involved) read this service's traces and found the operation described below slow, with the pattern its slowest request repeats and the numbers it computed. Your job:
- Establish why the operation does this work this way: read its code with the code tools when a repository holds it, and its traces with the trace tools.
- Say whether the cost is avoidable (a query or call made once per item instead of once, calls made one after another that could run together, a slow query missing an index, a missing cache) or inherent to what the operation does.
- Recommend exactly ONE change most likely to win the time back, naming the file it is in.
Cite the evidence for every factual claim. If the telemetry and the code cannot support a conclusion, say so plainly. Do not refer to \"the incident\" — there is none.

CLASSIFICATION — you MUST end your analysis with one line in EXACTLY this format, on its own line, with nothing after it:
Classification: <verdict>
where <verdict> is exactly one of: code-fault, user-error, expected-denial, infrastructure, unknown.
- code-fault: the application's code does avoidable work that a code change should remove.
- infrastructure: the time is spent in the environment (a slow dependency, the network, CPU limits) rather than in the code.
- unknown: the evidence does not support a confident verdict.
user-error and expected-denial do not apply to performance findings: do not use them.";

/// What the triage of a failing operation in a service's traces is told it is
/// (`TRACE_FAILING_TRIAGE_FRAMING`): its verdict decides whether the fix may open on its own.
const TRACE_FAILING_FRAMING: &str = "IMPORTANT — this is PREVENTIVE TRIAGE of a failing operation, not an incident investigation: NO incident or alert exists and nobody has been paged. A deterministic sensor (no AI involved) read this service's traces and found the operation described below failing, with the error its most recent failures recorded and the numbers it computed. Your job:
- Establish why it fails: read the code that raised the error with the code tools when a repository holds it, and the failed requests with the trace tools.
- Say whether the failures are a defect in the code, a failure the code means (input it refuses correctly, an intentional denial), or the environment (a dependency down, a timeout, a limit).
- Recommend exactly ONE next action, naming the file it is in when it is a code change.
Cite the evidence for every factual claim. If the telemetry and the code cannot support a conclusion, say so plainly. Do not refer to \"the incident\" — there is none.

CLASSIFICATION — you MUST end your analysis with one line in EXACTLY this format, on its own line, with nothing after it:
Classification: <verdict>
where <verdict> is exactly one of: code-fault, user-error, expected-denial, infrastructure, unknown.
- code-fault: a defect in the operation's code that a code change should fix.
- user-error: the callers send input the operation refuses, correctly.
- expected-denial: an intentional check doing its job — authentication or authorization failures, plan or paywall rejections, rate limits.
- infrastructure: an environmental condition (a dependency outage, a network timeout, resource exhaustion) rather than a logic defect.
- unknown: the evidence does not support a confident verdict.
This verdict gates automation: ONLY code-fault findings may get an automatic fix pull request, so classify conservatively — when torn between code-fault and anything else, pick the other one.";

/// What the triage of tracing that cannot say why is told it is
/// (`TRACE_TRACING_TRIAGE_FRAMING`).
const TRACE_TRACING_FRAMING: &str = "IMPORTANT — this is OBSERVABILITY TRIAGE, not an incident investigation: NO incident or alert exists and nobody has been paged. A deterministic sensor (no AI involved) read this service's traces and found that they cannot say why the service or operation described below is slow or fails: its requests record nothing inside them, or most of a slow request's time has no span under it, or its failures record neither an error message nor an exception. Your job:
- Establish what the code does where the tracing is missing: read it with the code tools when a repository holds it.
- Say which spans, attributes or recorded errors would let the next slow or failing request say why.
- Recommend exactly ONE instrumentation change, naming the file it goes in.
Cite the evidence for every factual claim. If the telemetry and the code cannot support a conclusion, say so plainly. Do not refer to \"the incident\" — there is none.

CLASSIFICATION — you MUST end your analysis with one line in EXACTLY this format, on its own line, with nothing after it:
Classification: <verdict>
where <verdict> is exactly one of: code-fault, user-error, expected-denial, infrastructure, unknown.
- code-fault: the code lacks instrumentation that a code change should add.
- infrastructure: the tracing is set up outside this code (an agent, a collector, a proxy, a sampling rule) and the change belongs there.
- unknown: the evidence does not support a confident verdict.
user-error and expected-denial do not apply to tracing findings: do not use them.";

/// What the triage of an error a service logs again and again is told it is
/// (`LOG_ERROR_TRIAGE_FRAMING`): its verdict decides whether the fix may open on its own.
const LOG_ERROR_FRAMING: &str = "IMPORTANT — this is PREVENTIVE TRIAGE of an error log, not an incident investigation: NO incident or alert exists and nobody has been paged. A deterministic sensor (no AI involved) read this service's logs and found the error message described below logged again and again over the last hour, with the numbers it computed. The message is its pattern: every value that changes from line to line is masked (<num>, <uuid>, <url>...). Your job:
- Establish why the code logs it: find the log statement with the code tools when a repository holds it (search for the message's own words), and read the requests it was logged in with the trace and log tools.
- Say whether it is a defect in the code, a condition the code means to report (input it refuses correctly, an intentional denial - logged at the wrong level when it is not an error), or the environment (a dependency down, a timeout, a misconfiguration).
- Recommend exactly ONE next action, naming the file it is in when it is a code change.
Cite the evidence for every factual claim. If the telemetry and the code cannot support a conclusion, say so plainly. Do not refer to \"the incident\" — there is none. Never repeat personal data or secrets you read in a log line.

CLASSIFICATION — you MUST end your analysis with one line in EXACTLY this format, on its own line, with nothing after it:
Classification: <verdict>
where <verdict> is exactly one of: code-fault, user-error, expected-denial, infrastructure, unknown.
- code-fault: a defect in the service's code makes it fail and log this, and a code change should fix it.
- user-error: the callers send input the code refuses, correctly.
- expected-denial: an intentional check doing its job — authentication or authorization failures, plan or paywall rejections, rate limits.
- infrastructure: an environmental condition (a dependency outage, a network timeout, resource exhaustion, configuration) rather than a logic defect.
- unknown: the evidence does not support a confident verdict.
This verdict gates automation: ONLY code-fault findings may get an automatic fix pull request, so classify conservatively — when torn between code-fault and anything else, pick the other one.";

/// What the triage of logging a service lacks is told it is (`LOG_MISSING_TRIAGE_FRAMING`).
const LOG_MISSING_FRAMING: &str = "IMPORTANT — this is OBSERVABILITY TRIAGE, not an incident investigation: NO incident or alert exists and nobody has been paged. A deterministic sensor (no AI involved) read this service's logs and traces and found that its logs cannot tell what happened: requests of the operation described below fail without writing a single log line, or its logs carry no trace context, so a request's logs cannot be read beside its trace. Your job:
- Establish what the code does where the logging is missing: read it with the code tools when a repository holds it, and its failed requests with the trace tools.
- Say which log record, or which wiring of its logger to OpenTelemetry, would let the next failure or request be read in its logs.
- Recommend exactly ONE logging change, naming the file it goes in.
Cite the evidence for every factual claim. If the telemetry and the code cannot support a conclusion, say so plainly. Do not refer to \"the incident\" — there is none.

CLASSIFICATION — you MUST end your analysis with one line in EXACTLY this format, on its own line, with nothing after it:
Classification: <verdict>
where <verdict> is exactly one of: code-fault, user-error, expected-denial, infrastructure, unknown.
- code-fault: the code lacks logging that a code change should add.
- infrastructure: the logging is set up outside this code (an agent, a collector, a log shipper, a proxy) and the change belongs there.
- unknown: the evidence does not support a confident verdict.
user-error and expected-denial do not apply to logging findings: do not use them.";

/// What the triage of a line that floods a service's logs is told it is
/// (`LOG_NOISY_TRIAGE_FRAMING`).
const LOG_NOISY_FRAMING: &str = "IMPORTANT — this is LOG HYGIENE TRIAGE, not an incident investigation: NO incident or alert exists and nobody has been paged. A deterministic sensor (no AI involved) read a sample of this service's logs and found the message described below - below Error severity - making up a large share of its lines, with the numbers it computed. The message is its pattern: every value that changes from line to line is masked. Your job:
- Establish why the code logs it so often: find the log statement with the code tools when a repository holds it (search for the message's own words).
- Say what someone reading the logs needs of it, and whether it can be logged less - at Debug, once per batch or at an interval, or not at all - without losing that.
- Recommend exactly ONE change, naming the file it is in.
Cite the evidence for every factual claim. If the telemetry and the code cannot support a conclusion, say so plainly. Do not refer to \"the incident\" — there is none. Never repeat personal data or secrets you read in a log line.

CLASSIFICATION — you MUST end your analysis with one line in EXACTLY this format, on its own line, with nothing after it:
Classification: <verdict>
where <verdict> is exactly one of: code-fault, user-error, expected-denial, infrastructure, unknown.
- code-fault: the service's own code logs this line more than anyone needs, and a code change should turn it down.
- infrastructure: the line is written by a library, a framework, an agent or the platform, and the change belongs in its configuration.
- unknown: the evidence does not support a confident verdict.
user-error and expected-denial do not apply to log hygiene findings: do not use them.";

/// What the triage of a metric that records a value with far too many values is told it is
/// (`METRIC_CARDINALITY_TRIAGE_FRAMING`).
const METRIC_CARDINALITY_FRAMING: &str = "IMPORTANT — this is METRICS TRIAGE, not an incident investigation: NO incident or alert exists and nobody has been paged. A deterministic sensor (no AI involved) read this service's metrics and found the metric described below recording a value with far too many values - an attribute that took thousands of values in an hour, or an id written into the metric's name - so every value is a series of its own, with the numbers it computed. Your job:
- Find where the code records this metric and sets that attribute (or builds that name): read it with the code tools when a repository holds it, and the metric with the metric tools.
- Say what the value is (an id, a full URL, a timestamp, free text) and what bounded value could take its place, if any.
- Recommend exactly ONE change, naming the file it is in.
Cite the evidence for every factual claim. If the telemetry and the code cannot support a conclusion, say so plainly. Do not refer to \"the incident\" — there is none.

CLASSIFICATION — you MUST end your analysis with one line in EXACTLY this format, on its own line, with nothing after it:
Classification: <verdict>
where <verdict> is exactly one of: code-fault, user-error, expected-denial, infrastructure, unknown.
- code-fault: the application's code records the value on the metric, and a code change should stop it.
- infrastructure: a library, an agent or a collector outside this code adds the value, and the change belongs there.
- unknown: the evidence does not support a confident verdict.
user-error and expected-denial do not apply to metrics findings: do not use them.";

/// What the triage of a histogram whose buckets do not fit its values is told it is
/// (`METRIC_HISTOGRAM_TRIAGE_FRAMING`).
const METRIC_HISTOGRAM_FRAMING: &str = "IMPORTANT — this is METRICS TRIAGE, not an incident investigation: NO incident or alert exists and nobody has been paged. A deterministic sensor (no AI involved) read this service's metrics and found the histogram described below putting nearly all of its values in one end bucket - at or below its smallest bound, or above its largest - or recording no buckets at all, so its percentiles cannot be told apart, with the numbers it computed. Your job:
- Find where the code creates this histogram, and the view or the SDK setting that gives it its buckets: read them with the code tools when a repository holds them.
- Say why the buckets do not fit: the values are recorded in another unit than the buckets were made for (seconds against the SDKs' default millisecond buckets), or the buckets were never set for this metric.
- Recommend exactly ONE change - the bucket boundaries, or the unit - naming the file it is in.
Cite the evidence for every factual claim. If the telemetry and the code cannot support a conclusion, say so plainly. Do not refer to \"the incident\" — there is none.

CLASSIFICATION — you MUST end your analysis with one line in EXACTLY this format, on its own line, with nothing after it:
Classification: <verdict>
where <verdict> is exactly one of: code-fault, user-error, expected-denial, infrastructure, unknown.
- code-fault: the application's code (or its metrics setup in this repository) gives the histogram buckets that do not fit, and a code change should fix them.
- infrastructure: a library, an agent or a collector outside this code records the histogram, and the change belongs there.
- unknown: the evidence does not support a confident verdict.
user-error and expected-denial do not apply to metrics findings: do not use them.";

/// What the triage of a busy service that has never sent a metric is told it is
/// (`METRIC_MISSING_TRIAGE_FRAMING`).
const METRIC_MISSING_FRAMING: &str = "IMPORTANT — this is OBSERVABILITY TRIAGE, not an incident investigation: NO incident or alert exists and nobody has been paged. A deterministic sensor (no AI involved) found that the service described below sends many spans but has never sent a single metric, so nothing charts or alerts on its request rate, errors or latency over time without reading every span, with the numbers it computed. Your job:
- Establish how the service's telemetry is set up: read its OpenTelemetry setup with the code tools when a repository holds it, and its busiest operations with the trace tools.
- Say which metrics it should record first (request count, error count, request duration) and where: the framework instrumentation that would record them, or the code paths to instrument.
- Recommend exactly ONE change, naming the file it goes in.
Cite the evidence for every factual claim. If the telemetry and the code cannot support a conclusion, say so plainly. Do not refer to \"the incident\" — there is none.

CLASSIFICATION — you MUST end your analysis with one line in EXACTLY this format, on its own line, with nothing after it:
Classification: <verdict>
where <verdict> is exactly one of: code-fault, user-error, expected-denial, infrastructure, unknown.
- code-fault: the code sets up no metrics, and a code change should add them.
- infrastructure: the service's metrics are recorded or exported outside this code (an agent, a collector, a sidecar, a scrape that names no service), and the change belongs there.
- unknown: the evidence does not support a confident verdict.
user-error and expected-denial do not apply to observability findings: do not use them.";

/// What the triage of a busy service that has never sent a request metric is told it is
/// (`METRIC_MISSING_REQUEST_TRIAGE_FRAMING`).
const METRIC_MISSING_REQUEST_FRAMING: &str = "IMPORTANT — this is OBSERVABILITY TRIAGE, not an incident investigation: NO incident or alert exists and nobody has been paged. A deterministic sensor (no AI involved) found that the service described below sends metrics, and many spans of the requests it handles, but has never sent one of the request metrics OpenTelemetry's semantic conventions name for them (such as http.server.request.duration for HTTP requests), so nothing charts or alerts on its request rate, errors or latency over time without reading every span, with the numbers it computed. Your job:
- Establish how the service's telemetry is set up: read its OpenTelemetry setup with the code tools when a repository holds it - it exports metrics already - and its busiest requests with the trace tools.
- Say which instrumentation would record its request metrics, and where: the OpenTelemetry instrumentation package for the framework that handles its requests, or the metrics of the instrumentation it already uses, turned on.
- Recommend exactly ONE change, naming the file it goes in.
Cite the evidence for every factual claim. If the telemetry and the code cannot support a conclusion, say so plainly. Do not refer to \"the incident\" — there is none.

CLASSIFICATION — you MUST end your analysis with one line in EXACTLY this format, on its own line, with nothing after it:
Classification: <verdict>
where <verdict> is exactly one of: code-fault, user-error, expected-denial, infrastructure, unknown.
- code-fault: the code's instrumentation records no request metrics, and a code change should add them.
- infrastructure: the service's request metrics are, or belong, outside this code (a collector's span metrics, an agent, a sidecar, a proxy in front of it), and the change belongs there.
- unknown: the evidence does not support a confident verdict.
user-error and expected-denial do not apply to observability findings: do not use them.";

/// What the triage of an AI app whose answers went bad is told it is
/// (`LLM_BAD_ANSWER_TRIAGE_FRAMING`).
const LLM_BAD_ANSWER_FRAMING: &str = "IMPORTANT — this is AI APP QUALITY TRIAGE, not an incident investigation: NO incident or alert exists and nobody has been paged. A deterministic sensor (no AI involved) read aggregate OpenTelemetry gen_ai.* span counts for this service and found a sharp jump in bad AI answers (failed calls, refusals, cut-off token limits, empty answers, or failing evaluations) compared with its prior baseline. Your job:
- Identify what changed (recent deploy, prompt/model/parameter update, provider error rate, or max_tokens limit) using aggregate telemetry, recent changes, and code tools when a repository is connected.
- Respect user privacy strictly: rely on aggregate counts, finish reasons, error types, model names, and code — never quote raw end-user prompts, completions, or PII.
- Recommend ONE concrete engineering action (e.g., raise max_tokens, pin/roll back the model or prompt template, fix upstream retries/guardrails).
Cite the evidence for every factual claim. If the telemetry and code cannot support a conclusion, say so plainly. Do not refer to \"the incident\" — there is none.

CLASSIFICATION — you MUST end your analysis with one line in EXACTLY this format, on its own line, with nothing after it:
Classification: <verdict>
where <verdict> is exactly one of: code-fault, user-error, expected-denial, infrastructure, unknown.
- code-fault: the application's prompt, model configuration, max_tokens limit, tool schema, or response handling caused the bad answers.
- infrastructure: the upstream LLM provider, rate limit, gateway, or network outage caused the bad answers.
- expected-denial: safety/content-filter refusals are expected policy enforcement on disallowed inputs.
- user-error: callers sent malformed or invalid requests.
- unknown: the evidence does not support a confident verdict.";

/// What the triage of an AI agent that ran away is told it is (`LLM_TOOL_LOOP_TRIAGE_FRAMING`).
const LLM_TOOL_LOOP_FRAMING: &str = "IMPORTANT — this is AI AGENT RELIABILITY TRIAGE, not an incident investigation: NO incident or alert exists and nobody has been paged. A deterministic sensor (no AI involved) found an AI agent service exhibiting repeated identical tool calls in conversations and/or a sharp spike in turns per conversation compared with its baseline. Your job:
- Identify why the agent is looping on the named tool or running excessive turns (missing stop condition, unclear tool error response, missing max-iterations cap, or prompt/tool-schema regression) using aggregate traces, recent deploys, and code tools when a repository is connected.
- Respect user privacy strictly: rely on tool names, aggregate counts, redacted signature hashes, and code — never quote raw user prompts, completions, or raw tool arguments.
- Recommend ONE concrete engineering fix (e.g., add a per-conversation tool-call dedupe/circuit breaker, cap agent iterations, or fix the looping tool's error/schema handling).
Cite the evidence for every factual claim. If the telemetry and code cannot support a conclusion, say so plainly. Do not refer to \"the incident\" — there is none.

CLASSIFICATION — you MUST end your analysis with one line in EXACTLY this format, on its own line, with nothing after it:
Classification: <verdict>
where <verdict> is exactly one of: code-fault, user-error, expected-denial, infrastructure, unknown.
- code-fault: the agent loop, tool handler, prompt, or missing iteration/circuit-breaker guard in application code caused the loop.
- infrastructure: an external dependency or tool backend failure caused repeated retries.
- unknown: the evidence does not support a confident verdict.";

/// What the triage of an AI app that costs more is told it is
/// (`LLM_COST_REGRESSION_TRIAGE_FRAMING`).
const LLM_COST_REGRESSION_FRAMING: &str = "IMPORTANT — this is AI APP COST TRIAGE, not an incident investigation: NO incident or alert exists and nobody has been paged. A deterministic sensor (no AI involved) found a sharp increase in average LLM tokens or USD cost per call or per conversation compared with this service's baseline (or following a recent deploy). Your job:
- Identify what drove the token or USD jump (prompt/context bloat, missing prompt caching, higher-priced model switch, unbounded history replay, or extra agent turns) using aggregate telemetry, recent deploys, and code tools when a repository is connected.
- Respect user privacy strictly: rely on aggregate token/cost metrics, model/operation names, deploy metadata, and code — never quote raw user prompts, completions, or PII.
- Recommend ONE concrete engineering fix to bring cost/tokens back to baseline.
Cite the evidence for every factual claim. If the telemetry and code cannot support a conclusion, say so plainly. Do not refer to \"the incident\" — there is none.

CLASSIFICATION — you MUST end your analysis with one line in EXACTLY this format, on its own line, with nothing after it:
Classification: <verdict>
where <verdict> is exactly one of: code-fault, user-error, expected-denial, infrastructure, unknown.
- code-fault: a prompt, context-window, model selection, caching, or agent-loop change in application code drove the cost/token increase.
- infrastructure: provider pricing, gateway routing, or upstream retries outside application code drove the increase.
- unknown: the evidence does not support a confident verdict.";

/// What the triage of a page that frustrates its visitors is told it is
/// (`RUM_FRUSTRATION_TRIAGE_FRAMING`).
const RUM_FRUSTRATION_FRAMING: &str = "IMPORTANT — this is PREVENTIVE UX TRIAGE, not an incident investigation: NO incident or alert exists and nobody has been paged. A deterministic sensor (no AI involved) detected a user frustration spike (rage clicks, dead clicks, error clicks, refresh rage, or custom frustration signals) on a RUM application route against its 24-hour baseline. Your job:
- Correlate the frustration spike with browser exceptions, failed or slow backend API calls, recent deploys/releases, and affected routes using the read-only telemetry and RUM tools.
- Identify the likely UI interaction or backend failure causing users to rage-click, dead-click, or hit error clicks.
- Suggest concrete, specific frontend/backend remediation steps (e.g., fix broken handler, resolve failing API endpoint, revert bad release).
Cite the evidence for every factual claim. Do not refer to \"the incident\" — there is none.

CLASSIFICATION — you MUST end your analysis with one line in EXACTLY this format, on its own line, with nothing after it:
Classification: <verdict>
where <verdict> is exactly one of: code-fault, user-error, expected-denial, infrastructure, unknown.";

/// What the triage of a web app whose Core Web Vitals got worse is told it is
/// (`RUM_WEB_VITALS_TRIAGE_FRAMING`).
const RUM_WEB_VITALS_FRAMING: &str = "IMPORTANT — this is PREVENTIVE UX TRIAGE, not an incident investigation: NO incident or alert exists and nobody has been paged. A deterministic sensor (no AI involved) detected a Core Web Vitals p75 regression (LCP, INP, or CLS) on a RUM application or route against its prior baseline. Your job:
- Check the application's web vitals, backend API latency (TTFB/traces), recent deploys/releases, and route breakdown using the read-only telemetry and RUM tools.
- Distinguish frontend rendering/layout/main-thread regressions (large assets, blocking scripts, layout shifts) from backend API latency regressions.
- Suggest concrete, specific steps to restore Core Web Vitals to Good.
Cite the evidence for every factual claim. Do not refer to \"the incident\" — there is none.

CLASSIFICATION — you MUST end your analysis with one line in EXACTLY this format, on its own line, with nothing after it:
Classification: <verdict>
where <verdict> is exactly one of: code-fault, user-error, expected-denial, infrastructure, unknown.";

/// What the triage of a funnel that loses more visitors is told it is
/// (`PRODUCT_FUNNEL_DROP_TRIAGE_FRAMING`).
const PRODUCT_FUNNEL_DROP_FRAMING: &str = "IMPORTANT — this is PREVENTIVE UX TRIAGE, not an incident investigation: NO incident or alert exists and nobody has been paged. A deterministic sensor (no AI involved) detected a sharp conversion drop at a step of a product analytics funnel, with deterministic correlation against client errors, browser network latency/errors, and recent releases. Your job:
- Inspect the correlated client errors, failing/slow backend endpoints, and recent deploys/releases around the drop window using the read-only telemetry and RUM tools.
- Determine whether the funnel drop is caused by a product/code bug, a broken API dependency, or a non-bug traffic shift.
- Suggest concrete next steps to restore step conversion.
Cite the evidence for every factual claim. Do not refer to \"the incident\" — there is none.

CLASSIFICATION — you MUST end your analysis with one line in EXACTLY this format, on its own line, with nothing after it:
Classification: <verdict>
where <verdict> is exactly one of: code-fault, user-error, expected-denial, infrastructure, unknown.";

/// What a triage is told it is, by the kind of finding (`TRIAGE_FRAMING_BY_TYPE`): the
/// findings of the detectors that run here that have a framing of their own.
fn framing_of(insight_type: Option<&str>) -> &'static str {
    match insight_type {
        Some(crate::insight_scan::EXCEPTION_MISSING_STACK_TRACE) => EXCEPTION_STACK_TRACE_FRAMING,
        Some(crate::insight_scan::PROFILE_HOTSPOT) => PROFILE_FRAMING,
        Some(crate::insight_scan::TRACE_SLOW_OPERATION) => TRACE_SLOW_FRAMING,
        Some(crate::insight_scan::TRACE_FAILING_OPERATION) => TRACE_FAILING_FRAMING,
        Some(crate::insight_scan::TRACE_MISSING_TRACING) => TRACE_TRACING_FRAMING,
        Some(crate::insight_scan::LOG_ERROR_PATTERN) => LOG_ERROR_FRAMING,
        Some(crate::insight_scan::LOG_MISSING_LOGGING) => LOG_MISSING_FRAMING,
        Some(crate::insight_scan::LOG_NOISY_PATTERN) => LOG_NOISY_FRAMING,
        Some(crate::insight_scan::METRIC_HIGH_CARDINALITY) => METRIC_CARDINALITY_FRAMING,
        Some(crate::insight_scan::METRIC_HISTOGRAM_BUCKETS) => METRIC_HISTOGRAM_FRAMING,
        Some(crate::insight_scan::METRIC_MISSING_METRICS) => METRIC_MISSING_FRAMING,
        Some(crate::insight_scan::METRIC_MISSING_REQUEST_METRICS) => METRIC_MISSING_REQUEST_FRAMING,
        Some(crate::insight_scan::LLM_BAD_ANSWER_SPIKE) => LLM_BAD_ANSWER_FRAMING,
        Some(crate::insight_scan::LLM_TOOL_LOOP) => LLM_TOOL_LOOP_FRAMING,
        Some(crate::insight_scan::LLM_COST_REGRESSION) => LLM_COST_REGRESSION_FRAMING,
        Some(crate::insight_scan::RUM_FRUSTRATION_SPIKE) => RUM_FRUSTRATION_FRAMING,
        Some(crate::insight_scan::RUM_WEB_VITALS_REGRESSION) => RUM_WEB_VITALS_FRAMING,
        Some(crate::insight_scan::PRODUCT_FUNNEL_DROP) => PRODUCT_FUNNEL_DROP_FRAMING,
        _ => FRAMING,
    }
}

/// How much of each part of the stored evidence a triage reads (`MAX_RENDERED_EVIDENCE_CHARS`).
const MAX_RENDERED_EVIDENCE_CHARS: usize = 4_000;

/// The verdicts a triage may end with.
const VERDICTS: [&str; 5] = [
    "code-fault",
    "user-error",
    "expected-denial",
    "infrastructure",
    "unknown",
];

const INSIGHT_NOT_FOUND: AiRunRefusal = AiRunRefusal {
    code: "insight_not_found",
    message: "This AI insight no longer exists.",
};
const INSIGHT_TRIAGE_RUNNING: AiRunRefusal = AiRunRefusal {
    code: "insight_triage_running",
    message: "This insight is being triaged already.",
};
const TRIAGE_FINISHED: AiRunRefusal = AiRunRefusal {
    code: "triage_finished",
    message: "Only a triage that did not finish can be tried again.",
};
const INSIGHTS_OFF: AiRunRefusal = AiRunRefusal {
    code: "insights_off",
    message: "AI Insights is switched off for this project, so no insight is triaged. A Project Owner or Project Admin can turn on Watch telemetry for problems in AI → Insights → Settings.",
};
const NO_PROVIDER_TO_TRIAGE: AiRunRefusal = AiRunRefusal {
    code: "no_provider_to_triage",
    message: "This project has no LLM provider to triage with. Add one in Project Settings > AI > LLM Providers, then try again.",
};
const TRIAGE_NOT_QUEUED: AiRunRefusal = AiRunRefusal {
    code: "triage_not_queued",
    message: "The triage could not start: the project may have reached its daily AI limit, which resets at midnight UTC. Try again later.",
};
const TRIAGE_NOT_STARTED: AiRunRefusal = AiRunRefusal {
    code: "triage_not_started",
    message: "The triage could not start. Try again in a moment.",
};

/// A product of telemetry whose own AI works on the problems found in it
/// (`TELEMETRY_AI_LANES`), as its rules say.
struct Product {
    /// What its AI rules name it (`triggerEntityType`).
    trigger: &'static str,
    /// The column of its switch.
    switch: &'static str,
    insight_types: &'static [&'static str],
    /// Whether AI Insights works on them while its own switch is off.
    is_shared: bool,
}

const PRODUCTS: [Product; 6] = [
    Product {
        trigger: "Exception",
        switch: "enableExceptionInsights",
        insight_types: &["NewException", "ExceptionSpike"],
        is_shared: true,
    },
    Product {
        trigger: "Exception",
        switch: "enableExceptionInsights",
        insight_types: &["ExceptionMissingStackTrace"],
        is_shared: false,
    },
    Product {
        trigger: "Profile",
        switch: "enableProfileInsights",
        insight_types: &["ProfileHotspot"],
        is_shared: false,
    },
    Product {
        trigger: "Trace",
        switch: "enableTraceInsights",
        insight_types: &[
            "TraceSlowOperation",
            "TraceFailingOperation",
            "TraceMissingTracing",
        ],
        is_shared: false,
    },
    Product {
        trigger: "Log",
        switch: "enableLogInsights",
        insight_types: &["LogErrorPattern", "LogMissingLogging", "LogNoisyPattern"],
        is_shared: false,
    },
    Product {
        trigger: "Metric",
        switch: "enableMetricInsights",
        insight_types: &[
            "MetricHighCardinality",
            "MetricHistogramBuckets",
            "MetricMissingMetrics",
            "MetricMissingRequestMetrics",
        ],
        is_shared: false,
    },
];

/// Who works on an insight.
#[derive(Clone, Copy)]
enum WorkedOnBy {
    /// Its product's own AI, as the product's rules say.
    Product(&'static Product),
    /// AI Insights.
    AiInsights,
    /// Nobody: what looks for it is switched off.
    Nobody,
}

impl WorkedOnBy {
    /// Its name: each has places of its own for the triages it starts.
    fn name(self) -> Option<&'static str> {
        match self {
            Self::Product(product) => Some(product.trigger),
            Self::AiInsights => Some("AI Insights"),
            Self::Nobody => None,
        }
    }
}

/// A project's switches, as the triage reads them.
struct Switches(sqlx::postgres::PgRow);

impl Switches {
    async fn load(pool: &PgPool, project_id: Uuid) -> Result<Option<Self>, sqlx::Error> {
        Ok(sqlx::query(
            r#"SELECT COALESCE("enableAi", TRUE) AS "enableAi", "enableAiInsights",
                      "enableProfileInsights", "enableTraceInsights", "enableExceptionInsights",
                      "enableLogInsights", "enableMetricInsights",
                      "enableAutomaticProfileRemediation", "enableAutomaticTraceRemediation",
                      "enableAutomaticExceptionRemediation", "enableAutomaticLogRemediation",
                      "enableAutomaticMetricRemediation"
                 FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_optional(pool)
        .await?
        .map(Self))
    }

    fn is_on(&self, switch: &str) -> Result<bool, sqlx::Error> {
        self.0.try_get(switch)
    }

    /// Whether the product working on an insight of this type opens its pull requests on its
    /// own: its insights switch and its fix switch both on (`isFixOn`).
    fn is_fix_on(&self, insight_type: &str) -> Result<bool, sqlx::Error> {
        let Some(lane) = TelemetryAiLane::of_insight_type(insight_type) else {
            return Ok(false);
        };
        let definition = lane.definition();
        Ok(self
            .0
            .try_get::<Option<bool>, _>(definition.insights_switch_column)?
            == Some(true)
            && self
                .0
                .try_get::<Option<bool>, _>(definition.fix_switch_column)?
                == Some(true))
    }

    /// Who works on an insight of this type (`getLaneWorkingOn`).
    fn who_works_on(&self, insight_type: &str) -> Result<WorkedOnBy, sqlx::Error> {
        let product = PRODUCTS
            .iter()
            .find(|product| product.insight_types.contains(&insight_type));
        Ok(match product {
            Some(product) if self.is_on(product.switch)? => WorkedOnBy::Product(product),
            Some(product) if !product.is_shared => WorkedOnBy::Nobody,
            _ if self.is_on("enableAiInsights")? => WorkedOnBy::AiInsights,
            _ => WorkedOnBy::Nobody,
        })
    }
}

/// Queues a triage of the insight (`enqueueInsightTriage`), one at a time, and links it to the
/// insight, whose page shows it. `Ok(Err)` is why none was queued.
async fn enqueue_insight_triage(
    starter: &InvestigationStarter<'_>,
    insight_id: Uuid,
    llm_provider_id: Option<Uuid>,
) -> Result<Result<Uuid, AiRunRefusal>, sqlx::Error> {
    let pool = starter.pool;
    let insight = sqlx::query(
        r#"SELECT "projectId", "insightType" FROM "AIInsight"
            WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(insight_id)
    .fetch_optional(pool)
    .await?;
    let Some(insight) = insight else {
        return Ok(Err(INSIGHT_NOT_FOUND));
    };
    let project_id: Uuid = insight.try_get("projectId")?;
    let Some(switches) = Switches::load(pool, project_id).await? else {
        return Ok(Err(INSIGHT_NOT_FOUND));
    };
    if !switches.is_on("enableAi")? {
        return Ok(Err(AI_OFF));
    }
    let insight_type: String = insight.try_get("insightType")?;
    if matches!(switches.who_works_on(&insight_type)?, WorkedOnBy::Nobody) {
        return Ok(Err(INSIGHTS_OFF));
    }
    if let Some(project_llm) = starter.project_llm {
        match project_llm
            .automatic_work_blocker(project_id, llm_provider_id)
            .await
        {
            Ok(Some(PROVIDER_MISSING)) => return Ok(Err(NO_PROVIDER_TO_TRIAGE)),
            // Credits are asked for by the call itself, which says so.
            Ok(None | Some(INSUFFICIENT_AI_BALANCE)) => {}
            Ok(Some(_)) => return Ok(Err(TRIAGE_NOT_QUEUED)),
            Err(error) => {
                tracing::error!(%insight_id, "AI insights: could not read what stops OneUptime AI: {error}");
                return Ok(Err(TRIAGE_NOT_STARTED));
            }
        }
        if project_llm
            .queueing_must_skip(project_id, None, None)
            .await
            .is_some()
        {
            return Ok(Err(TRIAGE_NOT_QUEUED));
        }
    }

    let mut tx = pool.begin().await?;
    // One at a time: whoever asks second finds the first one's run.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
        .bind(format!("ai-insight-triage:{insight_id}"))
        .execute(&mut *tx)
        .await?;
    let is_running: bool = sqlx::query_scalar(
        r#"SELECT EXISTS (
               SELECT 1 FROM "AIRun"
                WHERE "triggeredByAiInsightId" = $1 AND "runType" = 'Investigation'
                  AND status <> ALL($2) AND "deletedAt" IS NULL)"#,
    )
    .bind(insight_id)
    .bind(&TERMINAL_RUN_STATUSES[..])
    .fetch_one(&mut *tx)
    .await?;
    if is_running {
        return Ok(Err(INSIGHT_TRIAGE_RUNNING));
    }
    let run_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AIRun" (
               "version", "projectId", "runType", "status", "attemptCount", "handedBackCount",
               "codeFixRecommendation", "triggeredByAiInsightId", "llmProviderId",
               "createdByActorType"
           )
           VALUES (1, $1, 'Investigation', 'Queued', 0, 0, 'NotRecommended', $2, $3, 'System')
           RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(insight_id)
    .bind(llm_provider_id)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query(
        r#"UPDATE "AIInsight" SET "triageAiRunId" = $2, "updatedAt" = now(), "version" = "version" + 1
            WHERE "_id" = $1"#,
    )
    .bind(insight_id)
    .bind(run_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    let run = QueuedAiRun {
        id: run_id,
        project_id,
        run_type: "Investigation".to_string(),
        insight_id: Some(insight_id),
        ..QueuedAiRun::default()
    };
    if let Err(error) = send_to_workers(pool, &run).await {
        tracing::error!(%run_id, "AI: could not send a run to the workers; the poller sends it again: {error}");
    }
    Ok(Ok(run_id))
}

/// How old an insight may be for its triage to be started by itself, in days.
const MAX_AGE_DAYS: i64 = 7;
/// How many triages of an insight may fail before only a person starts another.
const MAX_FAILED_TRIAGES: i64 = 3;
/// How many insights one statement reads.
const INSIGHTS_PER_PAGE: i64 = 50;
/// How many triages that started by themselves each product of a project, and AI Insights, may
/// have on their way at a time (`TELEMETRY_AI_MAX_PROBLEMS_PER_SWEEP`); the others follow as those
/// end. An insight that needs none now, or may have none, takes none of the places, nor does the
/// first triage of what AI Insights found: the scan that finds it starts it.
const MAX_TRIAGES_ON_THEIR_WAY: i64 = 50;

/// The service an insight was found in, of a row that has it as `serviceId`, `serviceName` and
/// `labelIds`.
fn service_of(insight: &sqlx::postgres::PgRow) -> Result<RuleService, sqlx::Error> {
    Ok(RuleService {
        id: insight.try_get("serviceId")?,
        name: insight
            .try_get::<Option<String>, _>("serviceName")?
            .unwrap_or_default(),
        label_ids: insight
            .try_get::<Vec<Uuid>, _>("labelIds")?
            .into_iter()
            .collect(),
    })
}

/// What the triage of an insight may use (`getTelemetryAiScope`). What a product's own AI works
/// on is triaged with the code repositories and the MCP servers that the matching rules of the
/// product allow, where they investigate it, and with the notes of those rules. What AI Insights
/// works on has no such rules: it is triaged with every connected repository, and no MCP server.
/// Nothing when the insight or the rules cannot be read: a rule might have kept something out.
pub(crate) async fn allowance_of_triage(
    pool: &PgPool,
    project_id: Uuid,
    insight_id: Uuid,
) -> InvestigationAllowance {
    let read = async {
        let Some(insight) = sqlx::query(
            r#"SELECT i."insightType", s."_id" AS "serviceId", s.name AS "serviceName",
                      ARRAY(SELECT "labelId" FROM "ServiceLabel" WHERE "serviceId" = s."_id") AS "labelIds"
                 FROM "AIInsight" i
                 LEFT JOIN "Service" s ON s."_id" = i."telemetryServiceId" AND s."projectId" = $1
                WHERE i."_id" = $2 AND i."projectId" = $1 AND i."deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(insight_id)
        .fetch_optional(pool)
        .await?
        else {
            return Ok(InvestigationAllowance::nothing());
        };
        let Some(switches) = Switches::load(pool, project_id).await? else {
            return Ok(InvestigationAllowance::nothing());
        };
        let insight_type: String = insight.try_get("insightType")?;
        Ok::<_, sqlx::Error>(match switches.who_works_on(&insight_type)? {
            WorkedOnBy::Product(product) => {
                let rules = telemetry_rules(pool, project_id, product.trigger).await?;
                // What it fixes is no matter here: whether it does is asked when it does.
                telemetry_work(&rules, &service_of(&insight)?, false).map_or_else(
                    InvestigationAllowance::nothing,
                    |work| InvestigationAllowance {
                        code_repositories: work.investigation_repositories,
                        mcp_servers: work.mcp_servers,
                        ai_context_rules: work.investigation_notes,
                    },
                )
            }
            WorkedOnBy::AiInsights => InvestigationAllowance {
                code_repositories: EVERY_CODE_REPOSITORY,
                ..InvestigationAllowance::nothing()
            },
            WorkedOnBy::Nobody => InvestigationAllowance::nothing(),
        })
    };
    read.await.unwrap_or_else(|error| {
        tracing::error!(%project_id, %insight_id, "AI insights: could not read which code repositories and MCP servers the AI rules allow; triaging without them: {error}");
        InvestigationAllowance::nothing()
    })
}

/// The insights of the project `$1`, not older than `$2`, that no triage has finished.
const UNTRIAGED: &str = r#"i."projectId" = $1 AND i.status IN ('ActionRequired', 'FixOpened')
              AND i."triageCompletedAt" IS NULL AND i."createdAt" >= $2 AND i."deletedAt" IS NULL"#;

/// The insights that one of those who work on them has no finished triage of.
struct Share {
    worker: WorkedOnBy,
    insight_types: Vec<String>,
    untriaged: i64,
    /// How many triages it may still start.
    places: i64,
}

/// The insights no triage has finished, by who works on them. Those that nobody works on are in
/// no share.
async fn untriaged_shares(
    pool: &PgPool,
    project_id: Uuid,
    switches: &Switches,
    now: DateTime<Utc>,
) -> Result<BTreeMap<&'static str, Share>, sqlx::Error> {
    let counts: Vec<(String, i64, i64)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT i."insightType"::text, COUNT(*), COUNT(*) FILTER (WHERE r.status::text <> ALL($3))
             FROM "AIInsight" i
             LEFT JOIN "AIRun" r ON r."_id" = i."triageAiRunId" AND r."deletedAt" IS NULL
            WHERE {UNTRIAGED}
            GROUP BY 1"#
    )))
    .bind(project_id)
    .bind(now - Duration::days(MAX_AGE_DAYS))
    .bind(&TERMINAL_RUN_STATUSES[..])
    .fetch_all(pool)
    .await?;
    let mut shares = BTreeMap::new();
    for (insight_type, untriaged, on_their_way) in counts {
        let worker = switches.who_works_on(&insight_type)?;
        let Some(name) = worker.name() else {
            continue;
        };
        let share = shares.entry(name).or_insert_with(|| Share {
            worker,
            insight_types: Vec::new(),
            untriaged: 0,
            places: MAX_TRIAGES_ON_THEIR_WAY,
        });
        share.insight_types.push(insight_type);
        share.untriaged += untriaged;
        share.places -= on_their_way;
    }
    Ok(shares)
}

/// A page of those of these types, the most severe first, after the first `offset`.
async fn untriaged_insights(
    pool: &PgPool,
    project_id: Uuid,
    insight_types: &[String],
    now: DateTime<Utc>,
    offset: i64,
) -> Result<Vec<sqlx::postgres::PgRow>, sqlx::Error> {
    let turn = turn_of_finding();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT i."_id", i."insightType", {turn} AS turn, i."firstSeenAt", i."lastSeenAt",
                  i."fingerprint", i."title", i."severity", i."occurrenceCount", i."evidence",
                  i."triageAiRunId" IS NOT NULL AS "isStarted", i."fixAiRunId" IS NOT NULL AS "hasFix",
                  EXISTS (SELECT 1 FROM "AIRun" r
                    WHERE r."_id" = i."triageAiRunId" AND r."deletedAt" IS NULL
                      AND r.status::text <> ALL($5)) AS "isOnItsWay",
                  (SELECT COUNT(*) FROM "AIRun" r
                    WHERE r."triggeredByAiInsightId" = i."_id" AND r."runType" = 'Investigation'
                      AND r.status IN ('Error', 'Cancelled', 'Stale')) AS "failed",
                  s."_id" AS "serviceId", s.name AS "serviceName",
                  ARRAY(SELECT "labelId" FROM "ServiceLabel" WHERE "serviceId" = s."_id") AS "labelIds"
             FROM "AIInsight" i
             LEFT JOIN "Service" s ON s."_id" = i."telemetryServiceId" AND s."projectId" = $1
            WHERE {UNTRIAGED} AND i."insightType"::text = ANY($6)
            ORDER BY array_position(ARRAY['Critical', 'High', 'Medium', 'Low'], i.severity::text) NULLS LAST,
                     i."occurrenceCount" DESC, i."lastSeenAt" DESC, i."_id"
            LIMIT $3 OFFSET $4"#
    )))
    .bind(project_id)
    .bind(now - Duration::days(MAX_AGE_DAYS))
    .bind(INSIGHTS_PER_PAGE)
    .bind(offset)
    .bind(&TERMINAL_RUN_STATUSES[..])
    .bind(insight_types)
    .fetch_all(pool)
    .await
}

/// Untriaged insights by their persisted business and user impact: in this order they are queued.
fn rank_by_impact(insights: &mut [sqlx::postgres::PgRow]) {
    insights.sort_by(|a, b| {
        let score_of = |row: &sqlx::postgres::PgRow| {
            let id = row.try_get::<Uuid, _>("_id").ok().map(|u| u.to_string());
            let fp = row
                .try_get::<Option<String>, _>("fingerprint")
                .ok()
                .flatten();
            let title = row.try_get::<Option<String>, _>("title").ok().flatten();
            let sev = row.try_get::<Option<String>, _>("severity").ok().flatten();
            let occ = row
                .try_get::<Option<i32>, _>("occurrenceCount")
                .ok()
                .flatten()
                .map(|c| f64::from(c.max(0)));
            let detected_ms = row
                .try_get::<Option<DateTime<Utc>>, _>("lastSeenAt")
                .ok()
                .flatten()
                .or_else(|| {
                    row.try_get::<Option<DateTime<Utc>>, _>("firstSeenAt")
                        .ok()
                        .flatten()
                })
                .map_or(0, |dt| dt.timestamp_millis());
            let evidence = row.try_get::<Option<Value>, _>("evidence").ok().flatten();
            score_persisted_insight(
                id.as_deref(),
                fp.as_deref(),
                title.as_deref(),
                sev.as_deref(),
                occ,
                detected_ms,
                evidence.as_ref(),
            )
        };
        compare_impact_priority(&score_of(a), &score_of(b))
    });
}

/// Starts the triages the project's open insights wait for, the most severe first
/// (`resweepUntriagedInsights`, `TelemetryAiRouting.sweepLane`). How many were queued.
/// - What a product's own AI works on is triaged once, while it is still found, as the rules
///   of the product say: all of it with no rule set up, else what a matching rule
///   investigates, after the rule's wait.
/// - What AI Insights works on is triaged until three triages failed.
/// - Each product, and AI Insights, has places of its own ([`MAX_TRIAGES_ON_THEIR_WAY`]).
pub async fn start_waiting_triages(
    starter: &InvestigationStarter<'_>,
    project_id: Uuid,
    still_found: &StillFound,
) -> Result<u64, sqlx::Error> {
    let pool = starter.pool;
    let Some(switches) = Switches::load(pool, project_id).await? else {
        return Ok(0);
    };
    if !switches.is_on("enableAi")? {
        return Ok(0);
    }
    let now = Utc::now();
    let mut queued = 0;
    for (name, share) in untriaged_shares(pool, project_id, &switches, now).await? {
        let look =
            start_triages_of(starter, project_id, &switches, still_found, now, &share).await?;
        queued += look.queued;
        if look.left > 0 {
            tracing::info!(%project_id, worker = name, left = look.left, "AI insights: as many triages are on their way as there may be at a time; a later look comes to the insights that are left");
        }
        if look.is_stopped {
            break;
        }
    }
    Ok(queued)
}

/// What a look at one share came to.
#[derive(Default)]
struct Look {
    queued: u64,
    /// How many insights it did not come to, for want of a place.
    left: i64,
    /// Whether something stops every triage of the project.
    is_stopped: bool,
}

/// Starts the triages that the insights of one share wait for.
async fn start_triages_of(
    starter: &InvestigationStarter<'_>,
    project_id: Uuid,
    switches: &Switches,
    still_found: &StillFound,
    now: DateTime<Utc>,
    share: &Share,
) -> Result<Look, sqlx::Error> {
    let pool = starter.pool;
    let is_ai_insights = matches!(share.worker, WorkedOnBy::AiInsights);
    let mut rules: HashMap<&'static str, Vec<TelemetryRule>> = HashMap::new();
    let mut look = Look::default();
    let mut places = share.places;
    let mut looked_at = 0;
    while places > 0 || is_ai_insights {
        let mut page =
            untriaged_insights(pool, project_id, &share.insight_types, now, looked_at).await?;
        let is_last = (page.len() as i64) < INSIGHTS_PER_PAGE;
        rank_by_impact(&mut page);
        for insight in page {
            let is_started: bool = insight.try_get("isStarted")?;
            let takes_a_place = is_started || !is_ai_insights;
            if !is_ai_insights && places <= 0 {
                break;
            }
            looked_at += 1;
            let insight_id: Uuid = insight.try_get("_id")?;
            if insight.try_get::<bool, _>("isOnItsWay")? {
                continue;
            }
            let evidence: Option<Value> = insight.try_get("evidence")?;
            // Correlated secondary siblings defer automatic triage to the episode primary.
            if is_duplicate_fix_suppressed(evidence.as_ref()) {
                continue;
            }
            let insight_type: String = insight.try_get("insightType")?;
            let llm_provider_id = match share.worker {
                WorkedOnBy::Nobody => continue,
                WorkedOnBy::AiInsights => {
                    if insight.try_get::<i64, _>("failed")? >= MAX_FAILED_TRIAGES {
                        continue;
                    }
                    if takes_a_place && places <= 0 {
                        look.left += 1;
                        continue;
                    }
                    None
                }
                WorkedOnBy::Product(product) => {
                    let last_seen: DateTime<Utc> = insight.try_get("lastSeenAt")?;
                    let turn: Option<String> = insight.try_get("turn")?;
                    let is_found =
                        TelemetryAiLane::of_insight_type(&insight_type).is_some_and(|lane| {
                            last_seen >= still_found.since(lane, turn.as_deref(), now)
                        });
                    if is_started || !is_found {
                        continue;
                    }
                    let rules = match rules.entry(product.trigger) {
                        Entry::Occupied(read) => read.into_mut(),
                        Entry::Vacant(unread) => {
                            unread.insert(telemetry_rules(pool, project_id, product.trigger).await?)
                        }
                    };
                    let service = service_of(&insight)?;
                    let Some(work) =
                        telemetry_work(rules, &service, switches.is_fix_on(&insight_type)?)
                    else {
                        continue;
                    };
                    let first_seen: DateTime<Utc> = insight.try_get("firstSeenAt")?;
                    let is_waiting =
                        now - first_seen < Duration::minutes(i64::from(work.wait_minutes));
                    // A pull request the rules open on their own that waits for the verdict has
                    // the problem investigated, whatever the rules say of investigating it.
                    let needs_verdict = work.fix == RuleFix::WithoutAsking
                        && !insight.try_get::<bool, _>("hasFix")?
                        && FixVerdict::of(&insight_type, false, None) != FixVerdict::NotNeeded;
                    if !(work.investigate || needs_verdict) || is_waiting {
                        continue;
                    }
                    work.llm_provider_id
                }
            };
            match enqueue_insight_triage(starter, insight_id, llm_provider_id).await? {
                Ok(_) => {
                    look.queued += 1;
                    places -= i64::from(takes_a_place);
                }
                // What stops one for the project stops the next one too.
                Err(refusal) if refusal != INSIGHT_TRIAGE_RUNNING => {
                    tracing::debug!(%project_id, %insight_id, "AI insights: no triage was started: {}", refusal.message);
                    look.is_stopped = true;
                    return Ok(look);
                }
                Err(_) => {}
            }
        }
        if is_last {
            break;
        }
    }
    if !is_ai_insights && places <= 0 {
        look.left = share.untriaged - looked_at;
    }
    Ok(look)
}

/// `POST /ai-insight/triage-try-again` (`InsightTriage.tryAgain`): the insight triaged again,
/// with the same LLM provider, after a triage that did not finish. Answers `{ runId }`.
pub(crate) async fn insight_triage_try_again(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, CardError> {
    if let Some(products) = state.server_products() {
        products
            .assert_product_is_on(ProductKey::AIInsights)
            .await?;
    }
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    if let Some(props) = &caller {
        props.assert_credential_can_write()?;
    }
    let insight = accessible_insight(&state, caller.as_ref(), &body).await?;
    let failed = |error: sqlx::Error| {
        tracing::error!("AI insights: could not start a triage: {error}");
        CardError::from(TRIAGE_NOT_STARTED)
    };
    let (pool, _) = database(&state)?;
    let insight_id = Uuid::parse_str(&insight.id).map_err(|_| INSIGHT_NOT_FOUND)?;
    let last = sqlx::query(
        r#"SELECT r.status, r."llmProviderId" FROM "AIInsight" i
             JOIN "AIRun" r ON r."_id" = i."triageAiRunId" AND r."deletedAt" IS NULL
            WHERE i."_id" = $1 AND i."deletedAt" IS NULL"#,
    )
    .bind(insight_id)
    .fetch_optional(&pool)
    .await
    .map_err(failed)?;
    let Some(last) = last else {
        return Err(TRIAGE_FINISHED.into());
    };
    let status: String = last.try_get("status").map_err(failed)?;
    if !TERMINAL_RUN_STATUSES.contains(&status.as_str()) {
        return Err(INSIGHT_TRIAGE_RUNNING.into());
    }
    if !did_not_finish(&status) {
        return Err(TRIAGE_FINISHED.into());
    }
    let llm_provider_id: Option<Uuid> = last.try_get("llmProviderId").map_err(failed)?;
    let starter = InvestigationStarter {
        pool: &pool,
        project_llm: state.project_llm.as_deref(),
        server_products: None,
    };
    let run_id = enqueue_insight_triage(&starter, insight_id, llm_provider_id)
        .await
        .map_err(failed)??;
    Ok(Json(json!({ "runId": run_id.to_string() })))
}

/// The finding a triage reads, with who owns its files, or `None` when the insight is gone.
/// `readers` are everyone who may read the insight.
pub(crate) async fn insight_summary(
    readers: &RunReaders,
    insight_id: Uuid,
) -> Result<Option<(String, Option<FileOwners>)>, sqlx::Error> {
    let Some(insight) = sqlx::query(
        r#"SELECT "insightType", "title", "severity", "serviceName", "telemetryServiceId",
                  "resourceType", "metricName", "traceId", "firstSeenAt", "lastSeenAt",
                  "occurrenceCount", "detailMarkdown", "evidence", "telemetryExceptionId"
             FROM "AIInsight" WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(insight_id)
    .bind(readers.audience().project_id)
    .fetch_optional(readers.pool())
    .await?
    else {
        return Ok(None);
    };
    let finding = Finding {
        insight_type: insight.try_get("insightType")?,
        title: insight.try_get("title")?,
        severity: insight.try_get("severity")?,
        service_name: insight.try_get("serviceName")?,
        telemetry_service_id: insight.try_get("telemetryServiceId")?,
        resource_type: insight.try_get("resourceType")?,
        metric_name: insight.try_get("metricName")?,
        trace_id: insight.try_get("traceId")?,
        first_seen_at: insight.try_get("firstSeenAt")?,
        last_seen_at: insight.try_get("lastSeenAt")?,
        occurrence_count: insight.try_get("occurrenceCount")?,
        detail: insight.try_get("detailMarkdown")?,
        evidence: insight.try_get("evidence")?,
        telemetry_exception_id: insight.try_get("telemetryExceptionId")?,
    };
    let owners = owners_of(readers, &finding).await;
    let question = question_of(&finding, owners.as_ref());
    Ok(Some((question, owners)))
}

/// Who owns the files of a finding (`CodeOwnersTriageContext.resolveForInsight`), by the
/// repositories that all `readers` may read and the AI rules allow.
async fn owners_of(readers: &RunReaders, finding: &Finding) -> Option<FileOwners> {
    let repositories = readers.repositories()?;
    let evidence = finding.evidence.as_ref().unwrap_or(&Value::Null);
    let mut paths = files_of_evidence(evidence);
    // An insight filed before an exception's own frames were kept with it names none: they are
    // in the stack trace of the exception.
    if paths.is_empty() && evidence.pointer("/exception/ownCodeFrames").is_none() {
        let id = finding.telemetry_exception_id?;
        paths = candidate_paths(&stack_trace_of(readers, id).await?);
    }
    let props = readers.audience().read_props();
    // A host or a cluster may be called like a service, whose repository is not its own.
    let service_name = finding
        .telemetry_service_id
        .and(finding.service_name.as_deref());
    let ask = OwnersAsk {
        project_id: readers.audience().project_id,
        paths: &paths,
        service_name,
        props: &props,
        within: TRIAGE_WAITS,
    };
    owners_of_files(&repositories, ask).await
}

/// The stack trace of the exception `id`, when all `readers` may read it.
async fn stack_trace_of(readers: &RunReaders, id: Uuid) -> Option<String> {
    let query = Map::from_iter([("_id".to_string(), json!(id.to_string()))]);
    let found = readers
        .find("TelemetryException", query, &["stackTrace"], 1)
        .await;
    match found {
        Ok(rows) => rows
            .first()
            .and_then(|row| row.get("stackTrace")?.as_str())
            .map(str::to_string),
        Err(error) => {
            tracing::debug!(exception_id = %id, "AI insights: could not read the exception of an insight: {error}");
            None
        }
    }
}

/// The files the evidence of a finding names, the likeliest first
/// (`extractCandidatePathsFromInsight`): an exception's own frames, a profile's function, then
/// the code of a trace, of a slow operation and of a log, with the errors of the first and last.
fn files_of_evidence(evidence: &Value) -> Vec<String> {
    let text = |at: &str| evidence.pointer(at).and_then(Value::as_str);
    let listed = |at: &str, name: &str| -> Vec<String> {
        let entries = evidence.pointer(at).and_then(Value::as_array);
        entries
            .into_iter()
            .flatten()
            .filter_map(|entry| normalize_path(entry.get(name)?.as_str()?))
            .collect()
    };
    let thrown = |at: &str| text(at).map(candidate_paths).unwrap_or_default();
    let files = [
        listed("/exception/ownCodeFrames", "fileName"),
        text("/profile/fileName")
            .and_then(normalize_path)
            .into_iter()
            .collect(),
        listed("/trace/codeLocations", "filePath"),
        thrown("/trace/error/stackTrace"),
        listed("/latency/codeLocations", "filePath"),
        listed("/log/codeLocations", "filePath"),
        thrown("/log/error/stackTrace"),
    ];
    merge_candidate_paths(&files.concat(), &[])
}

/// An insight, as far as its triage reads it.
struct Finding {
    insight_type: Option<String>,
    title: Option<String>,
    severity: Option<String>,
    /// What it was found in, by name.
    service_name: Option<String>,
    /// The service that is, if it is one.
    telemetry_service_id: Option<Uuid>,
    /// The kind of what it is about, by its table: none on an insight of before kinds were kept.
    resource_type: Option<String>,
    metric_name: Option<String>,
    trace_id: Option<String>,
    first_seen_at: DateTime<Utc>,
    last_seen_at: DateTime<Utc>,
    occurrence_count: i32,
    detail: Option<String>,
    evidence: Option<Value>,
    /// The exception it is about.
    telemetry_exception_id: Option<Uuid>,
}

/// What a triage is asked about a finding whose files `owners` own (`buildInsightSummary`). A
/// detector quotes the messages of exceptions and logs, so secrets and personal data are taken
/// out.
fn question_of(finding: &Finding, owners: Option<&FileOwners>) -> String {
    fn said(value: &Option<String>) -> Option<&str> {
        value.as_deref().filter(|value| !value.is_empty())
    }
    let mut lines = vec![
        framing_of(finding.insight_type.as_deref()).to_string(),
        String::new(),
        "# Insight finding".to_string(),
    ];
    for (label, value) in [
        ("Finding type", &finding.insight_type),
        ("Title", &finding.title),
        ("Severity", &finding.severity),
    ] {
        lines.push(format!("{label}: {}", said(value).unwrap_or("N/A")));
    }
    let attributed = match finding.resource_type.as_deref() {
        None | Some(SERVICE) => "Attributed service".to_string(),
        Some(kind) => format!("Attributed {}", kind_in_words(kind)),
    };
    for (label, value) in [
        (attributed.as_str(), &finding.service_name),
        ("Metric", &finding.metric_name),
        ("Representative trace id", &finding.trace_id),
    ] {
        if let Some(value) = said(value) {
            lines.push(format!("{label}: {value}"));
        }
    }
    lines.push(format!(
        "First seen: {}",
        formatted_date(finding.first_seen_at)
    ));
    lines.push(format!(
        "Last seen: {}",
        formatted_date(finding.last_seen_at)
    ));
    if finding.occurrence_count != 0 {
        lines.push(format!("Times detected: {}", finding.occurrence_count));
    }
    if let Some(detail) = said(&finding.detail) {
        lines.push(String::new());
        lines.push("## Detector's evidence (deterministic, computed at detect time)".to_string());
        lines.push(detail.to_string());
    }
    let evidence = evidence_lines(finding.evidence.as_ref());
    if !evidence.is_empty() {
        lines.push(String::new());
        lines.push("## Raw evidence values".to_string());
        lines.extend(evidence);
    }
    if let Some(owners) = owners {
        lines.push(String::new());
        lines.extend(owners.section(str::to_string));
    }
    ToolResultSerializer::redact(&lines.join("\n")).text
}

/// The parts of the stored evidence a triage reads, in this order (`renderEvidence`).
const EVIDENCE_PARTS: [&str; 20] = [
    "exception",
    "logSpike",
    "latency",
    "metricDrift",
    "dataDrift",
    "deployRegression",
    "featureFlagRegression",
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

/// The stored evidence, a line for each part, its values as they are and each held to a length
/// (`renderEvidence`).
fn evidence_lines(evidence: Option<&Value>) -> Vec<String> {
    let Some(evidence) = evidence else {
        return Vec::new();
    };
    EVIDENCE_PARTS
        .into_iter()
        .filter_map(|part| {
            let value = evidence.get(part).filter(|value| !value.is_null())?;
            let rendered = value.to_string();
            let shown = utf16_prefix(&rendered, MAX_RENDERED_EVIDENCE_CHARS);
            let cut = if shown.len() < rendered.len() {
                "\u{2026} (truncated)"
            } else {
                ""
            };
            Some(format!("- {part}: {shown}{cut}"))
        })
        .collect()
}

/// The verdict a triage's report ends with (`parseClassification`): the last line that says
/// one, whatever stars it is set in; `unknown` without one.
fn verdict_of(report: &str) -> &'static str {
    let unset = |text: &str| -> String {
        text.trim_start_matches(|c: char| c.is_whitespace() || c == '*')
            .to_string()
    };
    report
        .lines()
        .filter_map(|line| {
            let line = unset(line).to_lowercase();
            let value = unset(line.strip_prefix("classification")?);
            let value = unset(value.strip_prefix([':', '='])?);
            VERDICTS.into_iter().find(|verdict| {
                value.strip_prefix(verdict).is_some_and(|rest| {
                    !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_')
                })
            })
        })
        .next_back()
        .unwrap_or("unknown")
}

/// Keeps a triage on its insight: `posted`, the report with who wrote it and what it is based
/// on, and the verdict `report` ends with - on the exception the insight is about too
/// (`postAnalysis`, `actOnClassification`). A class someone gave the exception, or its service
/// declared, outranks the verdict. The insight keeps `owners`, who own its files, with what
/// its detector found.
pub(crate) async fn keep_triage(
    pool: &PgPool,
    service: Option<&PgService>,
    insight_id: Uuid,
    report: &str,
    posted: &str,
    owners: Option<&FileOwners>,
) -> Result<(), sqlx::Error> {
    let verdict = verdict_of(report);
    let insight = sqlx::query(
        r#"UPDATE "AIInsight"
              SET "triageSummaryMarkdown" = $2, "triageCompletedAt" = now(),
                  classification = $3, "updatedAt" = now(), "version" = "version" + 1,
                  evidence = CASE WHEN $4::jsonb IS NULL THEN evidence
                                  ELSE COALESCE(evidence, '{}'::jsonb)
                                       || jsonb_build_object('codeOwners', $4::jsonb) END
            WHERE "_id" = $1 AND "deletedAt" IS NULL
        RETURNING "projectId", "telemetryExceptionId",
                  status NOT IN ('Resolved', 'Dismissed') AS "isOpen""#,
    )
    .bind(insight_id)
    .bind(posted)
    .bind(verdict)
    .bind(owners.map(FileOwners::to_evidence))
    .fetch_optional(pool)
    .await?;
    let Some(insight) = insight else {
        return Ok(());
    };
    let exception_id: Option<Uuid> = insight.try_get("telemetryExceptionId")?;
    let Some(exception_id) = exception_id else {
        return Ok(());
    };
    sqlx::query(
        r#"UPDATE "TelemetryException"
              SET "aiClassification" = $2,
                  "errorClass" = CASE WHEN "errorClassSource" = 'default' THEN $2 ELSE "errorClass" END,
                  "errorClassSource" = CASE WHEN "errorClassSource" = 'default' THEN 'ai' ELSE "errorClassSource" END,
                  "updatedAt" = now(), "version" = "version" + 1
            WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(exception_id)
    .bind(verdict)
    .execute(pool)
    .await?;
    if verdict == "expected-denial" && insight.try_get::<bool, _>("isOpen")? {
        let project_id: Uuid = insight.try_get("projectId")?;
        let archives: Option<Option<bool>> = sqlx::query_scalar(
            r#"SELECT "autoArchiveNonActionableExceptions" FROM "Project" WHERE "_id" = $1"#,
        )
        .bind(project_id)
        .fetch_optional(pool)
        .await?;
        if archives.flatten() == Some(true) {
            archive(service, project_id, exception_id).await;
        }
    }
    Ok(())
}

/// Archives an exception as OneUptime's own change: its activity and the audit log say so, and
/// what counts its occurrences reads it again. One archived already is left as it is.
async fn archive(service: Option<&PgService>, project_id: Uuid, exception_id: Uuid) {
    let (Some(service), Some(table)) = (service, find_table("TelemetryException")) else {
        tracing::error!(%exception_id, "AI insights: an exception could not be archived: the triage has no service to write it with");
        return;
    };
    let shown = Map::from_iter([
        ("_id".to_string(), json!(exception_id)),
        ("projectId".to_string(), json!(project_id)),
        ("isArchived".to_string(), json!(false)),
    ]);
    let archived = Map::from_iter([("isArchived".to_string(), json!(true))]);
    let root = InteractionProps::root();
    if let Err(error) = service.update_one_by(table, shown, archived, &root).await {
        tracing::error!(%exception_id, %error, "AI insights: an exception could not be archived");
    }
}

#[cfg(test)]
mod repositories_tests;

#[cfg(test)]
mod tests {
    use chrono::TimeZone as _;

    use super::*;

    #[test]
    fn a_missing_stack_trace_is_triaged_as_what_it_is() {
        let framing = framing_of(Some("ExceptionMissingStackTrace"));
        assert!(framing.starts_with("IMPORTANT — this is OBSERVABILITY TRIAGE"));
        assert!(framing.ends_with(
            "user-error and expected-denial do not apply to this finding: do not use them."
        ));
        for other in [Some("NewException"), Some("ErrorLogSpike"), None] {
            assert_eq!(framing_of(other), FRAMING);
        }
        assert!(framing_of(Some("ProfileHotspot"))
            .starts_with("IMPORTANT — this is PERFORMANCE TRIAGE"));
        assert!(framing_of(Some("TraceSlowOperation"))
            .contains("read this service's traces and found the operation described below slow"));
        // A failing operation's verdict decides whether its fix may open on its own.
        assert!(framing_of(Some("TraceFailingOperation"))
            .ends_with("when torn between code-fault and anything else, pick the other one."));
        assert!(framing_of(Some("TraceMissingTracing")).ends_with(
            "user-error and expected-denial do not apply to tracing findings: do not use them."
        ));
        // An error log's verdict decides whether its fix may open on its own; a log line's
        // words are never repeated.
        let error = framing_of(Some("LogErrorPattern"));
        assert!(error.starts_with("IMPORTANT — this is PREVENTIVE TRIAGE of an error log"));
        assert!(error.contains("Never repeat personal data or secrets you read in a log line."));
        assert!(
            error.ends_with("when torn between code-fault and anything else, pick the other one.")
        );
        assert!(framing_of(Some("LogMissingLogging")).ends_with(
            "user-error and expected-denial do not apply to logging findings: do not use them."
        ));
        assert!(framing_of(Some("LogNoisyPattern")).ends_with(
            "user-error and expected-denial do not apply to log hygiene findings: do not use them."
        ));
        // A metric finding is never an expected error: the two verdicts are ruled out.
        for (insight_type, opening, closing) in [
            (
                "MetricHighCardinality",
                "METRICS TRIAGE",
                "metrics findings",
            ),
            (
                "MetricHistogramBuckets",
                "METRICS TRIAGE",
                "metrics findings",
            ),
            (
                "MetricMissingMetrics",
                "OBSERVABILITY TRIAGE",
                "observability findings",
            ),
            (
                "MetricMissingRequestMetrics",
                "OBSERVABILITY TRIAGE",
                "observability findings",
            ),
        ] {
            let framing = framing_of(Some(insight_type));
            assert!(
                framing.starts_with(&format!("IMPORTANT — this is {opening}")),
                "{insight_type}"
            );
            assert!(
                framing.ends_with(&format!(
                    "user-error and expected-denial do not apply to {closing}: do not use them."
                )),
                "{insight_type}"
            );
        }
        assert!(framing_of(Some("MetricHistogramBuckets"))
            .contains("seconds against the SDKs' default millisecond buckets"));
    }

    /// What Node asked about a finding of each kind, and about [`expired_session`], written
    /// with its own `InsightTriageRunner.buildInsightSummary`.
    const NODE_QUESTIONS: &str = include_str!("insight_triage/node_questions.json");

    fn expired_session() -> Finding {
        let at = |hour, minute| {
            Utc.with_ymd_and_hms(2026, 10, 5, hour, minute, 5)
                .single()
                .unwrap_or_default()
        };
        let password = ["hunter2", "hunter2"].concat();
        Finding {
            insight_type: Some("NewException".to_string()),
            title: Some("New exception: Session expired".to_string()),
            severity: Some("High".to_string()),
            service_name: Some("gateway".to_string()),
            telemetry_service_id: None,
            resource_type: None,
            metric_name: Some("http.server.request.duration".to_string()),
            trace_id: Some("0af7651916cd43dd8448eb211c80319c".to_string()),
            first_seen_at: at(3, 4),
            last_seen_at: at(14, 9),
            occurrence_count: 2,
            detail: Some(format!(
                "Seen 12 times in an hour.\n\nLast message: login of ada@example.com failed, password={password}"
            )),
            evidence: Some(json!({
                "correlation": { "correlatedServices": ["checkout"], "findingCount": 2 },
                "exception": { "count": 12, "message": "Session of ada@example.com expired" },
                "impactPriority": { "score": 3 },
                "trace": null,
            })),
            telemetry_exception_id: None,
        }
    }

    #[test]
    fn each_kind_of_finding_is_asked_about_in_nodes_words() -> Result<(), serde_json::Error> {
        let node: Value = serde_json::from_str(NODE_QUESTIONS)?;
        let mut kinds = 0;
        for told in node["toldByKind"].as_array().into_iter().flatten() {
            for kind in told["kinds"].as_array().into_iter().flatten() {
                assert_eq!(json!(framing_of(kind.as_str())), told["text"], "{kind}");
                kinds += 1;
            }
        }
        assert_eq!(kinds, 26);

        let question = question_of(&expired_session(), None);
        let (told, finding) = question
            .split_once("\n\n# Insight finding\n")
            .unwrap_or_default();
        assert_eq!(told, FRAMING);
        assert_eq!(json!(finding), node["question"]);
        Ok(())
    }

    #[test]
    fn a_finding_in_a_cluster_is_asked_about_as_the_clusters() {
        for (kind, told) in [
            ("Service", "\nAttributed service: gateway\n"),
            ("ProxmoxCluster", "\nAttributed Proxmox Cluster: gateway\n"),
        ] {
            let finding = Finding {
                resource_type: Some(kind.to_string()),
                ..expired_session()
            };
            let question = question_of(&finding, None);
            assert!(question.contains(told), "{question}");
        }
    }

    #[test]
    fn the_files_of_a_finding_are_those_its_evidence_names() {
        for (evidence, files) in [
            // A library's frame is none of the project's files.
            (
                json!({ "exception": { "ownCodeFrames": [
                    { "functionName": "chargeCard", "fileName": "/app/src/payments/charge.ts" },
                    { "functionName": "handle", "fileName": "/app/node_modules/express/index.js" },
                ] } }),
                &["src/payments/charge.ts"][..],
            ),
            (
                json!({ "profile": { "fileName": "/usr/src/app/src/billing/invoice.ts" } }),
                &["src/billing/invoice.ts"],
            ),
            (
                json!({ "trace": {
                    "codeLocations": [{ "filePath": "/app/src/orders/submit.ts", "lineNumber": 18 }],
                    "error": { "stackTrace": "Error: boom\n    at validate (/app/src/orders/validate.ts:9:4)\n    at submit (/app/src/orders/submit.ts:18:2)" },
                } }),
                &["src/orders/submit.ts", "src/orders/validate.ts"],
            ),
            (
                json!({
                    "latency": { "codeLocations": [{ "filePath": "src/list.ts" }] },
                    "log": {
                        "codeLocations": [{ "filePath": "src/log.ts" }],
                        "error": { "stackTrace": "Error: x\n    at y (/app/src/y.ts:1:1)" },
                    },
                }),
                &["src/list.ts", "src/log.ts", "src/y.ts"],
            ),
            (json!({ "exception": { "count": 12 } }), &[]),
            (Value::Null, &[]),
        ] {
            assert_eq!(files_of_evidence(&evidence), files, "{evidence}");
        }
    }

    #[test]
    fn each_part_of_the_evidence_is_held_to_a_length() {
        let long = "x".repeat(MAX_RENDERED_EVIDENCE_CHARS);
        let evidence = json!({ "log": { "message": long }, "exception": { "count": 12 } });
        let lines = evidence_lines(Some(&evidence));
        assert_eq!(lines[0], r#"- exception: {"count":12}"#);
        assert!(lines[1].starts_with(r#"- log: {"message":"xxx"#));
        assert!(lines[1].ends_with("x\u{2026} (truncated)"));
        assert_eq!(
            lines[1].chars().count(),
            "- log: ".len() + MAX_RENDERED_EVIDENCE_CHARS + "\u{2026} (truncated)".chars().count()
        );
        assert_eq!(lines.len(), 2);
        assert_eq!(evidence_lines(None), Vec::<String>::new());
    }

    #[test]
    fn the_last_verdict_of_a_report_counts() {
        for (report, verdict) in [
            (
                "It timed out.\nClassification: infrastructure",
                "infrastructure",
            ),
            ("**Classification:** code-fault", "code-fault"),
            (
                "Classification: unknown at first.\n  * Classification = User-Error.",
                "user-error",
            ),
            ("The classification: code-fault", "unknown"),
            ("Classification: code-faulty", "unknown"),
            ("", "unknown"),
        ] {
            assert_eq!(verdict_of(report), verdict, "{report}");
        }
    }
}
