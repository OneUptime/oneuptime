//! The tasks about an incident, an alert, a slow trace, or a service's logging and tracing.

use super::{
    cut, detail, detail_str, in_folder, one_line, short_title, ANALYSIS_LENGTH,
    COMMIT_TITLE_LENGTH, PULL_REQUEST_TITLE_LENGTH,
};
use crate::code_agent::ProductionQuestion;
use serde_json::Value;

/// What is done about the subject.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SubjectKind {
    /// The telemetry an investigation lacked is added.
    Instrumentation,
    /// A service's logging is cleaned up.
    Logging,
    /// A service's tracing is improved.
    Tracing,
    /// The cause that an investigation found is fixed.
    Incident,
    /// What made a trace slow is fixed.
    Performance,
}

/// The subject as the server describes it.
#[derive(Debug, Clone)]
pub(in crate::code_fix_task) struct SubjectTask {
    kind: SubjectKind,
    subject_type: String,
    subject_title: String,
    analysis: String,
    service: Option<String>,
    trace_id: Option<String>,
    is_private: bool,
}

/// What a change about a private record is called where everybody with access to the
/// repository reads it.
struct PrivateTexts {
    title: &'static str,
    heading: &'static str,
    why: &'static str,
    review_note: &'static str,
}

const PRIVATE_FIX: PrivateTexts = PrivateTexts {
    title: "fix: cause found by an AI investigation",
    heading: "Fix from an AI investigation",
    why: "OneUptime AI investigated a problem in production and found its cause in this code.",
    review_note: "> **Generated from an AI investigation - review before merging.** The change was written by an AI agent: check that it does what its summary says. Nothing is merged automatically.",
};

const PRIVATE_INSTRUMENTATION: PrivateTexts = PrivateTexts {
    title: "chore(observability): add telemetry an AI investigation lacked",
    heading: "Observability Improvement",
    why: "OneUptime AI investigated a problem in production and could not find its cause: the telemetry from this code was not enough. This change adds the missing logs, spans and metrics.",
    review_note: "> **Instrumentation only** - this PR must not change business logic. Review it before merging; nothing is merged automatically.",
};

/// What a fix may not do to make an alert or an error stop.
const KEEP_CHECKS: &str = "## Hard rule

- NEVER delete or weaken input validation, authentication, authorization, payment/plan checks or rate limits to make an alert, an error or a slow request go away. When the check is right, change nothing and say why.";

impl SubjectTask {
    pub(super) fn read(kind: SubjectKind, details: &Value, task: &Value) -> Self {
        let text = |key: &str| detail_str(details, task, key);
        let subject_type = text("subjectType").unwrap_or_else(|| {
            match kind {
                SubjectKind::Performance => "trace",
                SubjectKind::Logging | SubjectKind::Tracing => "service",
                SubjectKind::Incident | SubjectKind::Instrumentation => "incident",
            }
            .to_string()
        });
        Self {
            kind,
            subject_type,
            subject_title: text("subjectTitle")
                .or_else(|| text("title"))
                .unwrap_or_default(),
            analysis: text("analysisMarkdown").unwrap_or_default(),
            service: text("serviceName").map(|name| one_line(&name)),
            trace_id: text("traceId"),
            is_private: detail(details, task, "subjectIsPrivate").and_then(Value::as_bool)
                == Some(true),
        }
    }

    fn private_texts(&self) -> Option<&'static PrivateTexts> {
        self.is_private.then_some(match self.kind {
            SubjectKind::Instrumentation => &PRIVATE_INSTRUMENTATION,
            _ => &PRIVATE_FIX,
        })
    }

    pub(super) fn prompt(&self, folder: Option<&str>) -> String {
        let mut prompt = self.instructions(folder);
        if matches!(self.kind, SubjectKind::Incident | SubjectKind::Performance) {
            prompt = format!("{prompt}\n\n{KEEP_CHECKS}");
        }
        if !self.is_private {
            return prompt;
        }
        let subject_type = &self.subject_type;
        let private = format!(
            r#"## This {subject_type} is private

Your final summary becomes the pull request's description, and everyone with access to this repository can read it and the code you write - including people who may not see this {subject_type}. Write the summary about the code: what you changed, and why the code needed it. Do not name the {subject_type}, do not quote its title or the analysis above, and do not name a customer or a person from them. The same goes for the comments you write in the code."#
        );
        format!("{prompt}\n\n{private} And for the names you give to tests.")
    }

    fn instructions(&self, folder: Option<&str>) -> String {
        let Self {
            subject_type,
            subject_title,
            analysis,
            ..
        } = self;
        let named = |before: &str, after: &str| {
            self.service
                .as_deref()
                .map(|name| format!("{before}\"{name}\"{after}"))
                .unwrap_or_default()
        };
        let audited = |what: &str, prompt: String| {
            match folder {
            Some(folder) => format!(
                "The service code is located in the `{folder}` directory — audit THAT directory's {what}.\n\n{prompt}"
            ),
            None => prompt,
        }
        };
        match self.kind {
            SubjectKind::Instrumentation => {
                let affecting = named(" affecting the service ", "");
                in_folder(
                    folder,
                    format!(
                        r#"You are a software engineer improving the observability of a codebase.

OneUptime's autonomous AI SRE investigated a production {subject_type} titled "{subject_title}"{affecting} and could NOT determine the root cause — the available telemetry was INSUFFICIENT. Its full inconclusive analysis is below: it lists what was checked, what the evidence showed, and what was missing.

## Inconclusive Investigation Analysis

{analysis}

## Task

Add the missing observability to the code paths the analysis implicates, so the NEXT investigation of a similar signal can reach a conclusion. Steps:

1. Read the analysis carefully: identify which operations, services, or code paths it discusses and — most importantly — which questions it could NOT answer for lack of telemetry
2. Find those code paths in this repository
3. Add structured log statements at the decision points where the analysis lacked visibility, including the relevant identifiers/attributes a future investigation would query by
4. Wrap the operations the analysis discusses in OpenTelemetry spans (or the repository's existing tracing idiom) where they are missing, with span attributes covering the unknowns the analysis calls out
5. Add metric counters or histograms ONLY where the analysis explicitly mentions an unmeasured rate, count, or duration

## Requirements

- Follow the repository's EXISTING telemetry idioms exactly — use the logger, tracer, and metrics libraries already in use; do NOT introduce new dependencies or frameworks
- Do NOT change any business logic, control flow, error handling behavior, or return values — this change is instrumentation only
- Keep the diff small and focused: instrument the code paths the analysis implicates, not the whole codebase
- Never log secrets, credentials, tokens, or full request/response bodies
- If you cannot find the implicated code paths in this repository, explain why and make no changes

Please proceed with adding the missing instrumentation."#
                    ),
                )
            }
            SubjectKind::Logging => {
                let of_service = named(" (the service ", ")");
                audited(
                    "logging",
                    format!(
                        r#"You are a software engineer improving the LOGGING of a codebase{of_service}. This is an instrumentation-hygiene pass: you change how the code logs, never what the code does.

## Task

Audit the logging in this repository and improve it. Work through this checklist, applying whichever items you find violations of — and nothing else:

1. **Parameterize log messages.** Where dynamic values (user IDs, emails, order numbers, domains, request payloads) are interpolated directly into the message string, make the message static and move the values into structured fields/attributes using the repository's logging library. Static messages keep user data out of log text and make logs groupable and searchable.
2. **Never log secrets or personal data.** Remove or mask passwords, tokens, API keys, cookies, authorization headers, and full request/response bodies from log statements. Where the value is needed for debugging, log a stable identifier or a hash instead.
3. **Fix severity levels.** Expected/operational conditions (validation rejections, cache misses, retries that succeed) should not log at ERROR; genuine failures should not hide at DEBUG/INFO. Align levels with what an on-call engineer should be paged-adjacent about.
4. **Record exceptions properly.** Where code logs a raw stack trace into a log body (e.g. `logger.error(err)` string-dumps), switch to the logging/telemetry library's exception-recording mechanism so error trackers receive structured exception.type/message/stacktrace instead of scraping text.
5. **Correlate.** Where the repository already has tracing, ensure log statements flow through the instrumented logger so trace/span IDs attach to log records; do not hand-roll correlation IDs if the library provides them.
6. **Cut noise.** Collapse repetitive per-item logging inside loops into summaries; remove logs that state the obvious on every request. Be conservative — when in doubt, keep the log line.

## Requirements

- Use the logging library the repository ALREADY uses — do NOT introduce new dependencies or logging frameworks
- Do NOT change any business logic, control flow, error handling behavior, or return values — this change is logging only
- Do NOT delete error logging that surfaces genuine failures; an error that was visible must stay visible
- Keep the diff focused: fix the clearest violations rather than touching every file; prefer the service's hot paths and error paths
- Preserve existing code style and patterns
- If the logging is already in good shape, make no changes and explain why

Please proceed with auditing and improving the logging."#
                    ),
                )
            }
            SubjectKind::Tracing => {
                let of_service = named(" (the service ", ")");
                audited(
                    "tracing",
                    format!(
                        r#"You are a software engineer improving the DISTRIBUTED TRACING of a codebase{of_service}. This is an instrumentation-hygiene pass: you change how the code is traced, never what the code does.

## Task

Audit the tracing instrumentation in this repository and improve it. Work through this checklist, applying whichever items you find violations of — and nothing else:

1. **Cover the significant operations.** Add spans (using the tracing library the repository already uses — OpenTelemetry or its idiom) around entry points and significant operations that currently have none: request handlers, queue consumers, scheduled jobs, outbound calls, and expensive internal operations. Auto-instrumentation may already cover frameworks — only add manual spans where coverage is genuinely missing.
2. **Fix span names.** Span names must be LOW-CARDINALITY: operation templates ("GET /orders/:id", "process-payment"), never interpolated values ("GET /orders/12345", "process-payment for jane@x.com"). Move the dynamic values into span attributes.
3. **Record exceptions on spans correctly.** Where operations can fail, record the exception on the active span (recordException or the library's equivalent), set the span status to error on genuine failures, and set the escaped/unhandled semantics correctly — an exception that is caught and handled must not be recorded as unhandled.
4. **Stamp useful attributes.** Add semantic-convention attributes where cheap and safe (http.*, db.system/db.statement with bound parameters NOT interpolated values, messaging.*), and code.filepath/code.function on manual spans — these let observability tools map spans back to source. Never put secrets or personal data in attribute values.
5. **Propagate context.** Ensure trace context crosses async boundaries the repository uses (queues, background jobs, fire-and-forget calls) via the library's propagation API, so traces do not fracture mid-flow.
6. **If the repository has NO tracing at all**, add the minimal standard OpenTelemetry setup for its language/framework (SDK initialization + auto-instrumentation), configured via standard OTEL_* environment variables — do not hardcode endpoints or tokens.

## Requirements

- Use the tracing library the repository ALREADY uses; only introduce OpenTelemetry if there is no tracing at all (item 6), and then only the standard minimal setup
- Do NOT change any business logic, control flow, error handling behavior, or return values — this change is instrumentation only
- Keep the diff focused: instrument the clearest gaps rather than every function; prefer entry points, error paths, and outbound calls
- Never put secrets, credentials, tokens, or personal data in span names or attributes
- Preserve existing code style and patterns
- If the tracing is already in good shape, make no changes and explain why

Please proceed with auditing and improving the tracing."#
                    ),
                )
            }
            SubjectKind::Incident => {
                let affecting = named(" affecting the service ", "");
                let production = ProductionQuestion::Incident.instructions();
                in_folder(
                    folder,
                    format!(
                        r#"You are a senior software engineer fixing the root cause of a production {subject_type}.

OneUptime's autonomous AI SRE investigated a production {subject_type} titled "{subject_title}"{affecting} and identified a root cause. Its full analysis is below: it cites the telemetry evidence it examined and names the cause it concluded.

## Root Cause Analysis

{analysis}

## Task

Fix the root cause the analysis identifies. Steps:

1. Read the analysis carefully: identify the concluded root cause and which operations, services, or code paths it implicates
2. Find those code paths in this repository
3. Implement a fix for the identified cause
4. Make sure the fix handles edge cases appropriately
5. Include or adjust tests where this repository's conventions make it natural (existing test directories, naming patterns, frameworks already in use) — do NOT introduce a new test framework

## Requirements

- Keep the diff small and focused: fix the identified cause, nothing else
- Follow the repository's EXISTING conventions and code style exactly
- Do NOT add unrelated refactors, drive-by cleanups, or new dependencies
- If the analysis implicates configuration or infrastructure outside this repository, fix what IS in this repository and explain the rest
- If none of the implicated code paths are in this repository, or the analysis does not identify a fixable cause, explain why and make no changes

{production}

Please proceed with fixing the root cause."#
                    ),
                )
            }
            SubjectKind::Performance => {
                let from_service = named(" from the service ", "");
                let trace_id = self.trace_id();
                let production = ProductionQuestion::Performance.instructions();
                in_folder(
                    folder,
                    format!(
                        r#"You are a senior performance engineer fixing a measured performance problem in a production trace.

OneUptime analyzed the span tree of a production trace{from_service} DETERMINISTICALLY (no AI involved in the detection) and found the pattern(s) below. Every number is measured from the actual spans.

## Performance Evidence

{analysis}

## Task

Fix ONLY the evidenced pattern(s) above. What the right fix looks like depends on the pattern:

- **N+1 pattern** (many near-identical sibling operations): batch the repeated operation — one query with an IN/JOIN instead of one query per item, a bulk fetch instead of a per-item HTTP call, or a dataloader/cache where that is this codebase's idiom
- **Sequential siblings that could be parallel**: run the independent operations concurrently (e.g. Promise.all / asyncio.gather / errgroup — whatever this repository already uses); do NOT parallelize operations that depend on each other's results
- **Dominant slow span**: make the single dominant operation cheaper — add the missing index, narrow the selected columns, add caching, or restructure the hot operation, following what the evidence (statement/URL) implicates

Steps:

1. Read the evidence carefully: the span names, normalized statements, and URLs identify the exact operations
2. Find the code that emits those operations in this repository
3. Implement the fix for the evidenced pattern
4. Include or adjust tests where this repository's conventions make it natural (existing test directories, naming patterns, frameworks already in use) — do NOT introduce a new test framework

## Requirements

- Keep the diff small and focused: fix the evidenced pattern, nothing else
- NO speculative optimizations: do not touch code paths the evidence does not implicate, even if they look slow
- Follow the repository's EXISTING conventions and code style exactly
- Do NOT add unrelated refactors, drive-by cleanups, or new dependencies
- If the fix belongs in configuration or infrastructure outside this repository (e.g. a database index migration lives elsewhere), fix what IS in this repository and explain the rest
- If none of the implicated operations are emitted from this repository, explain why and make no changes

{production}

Please proceed with fixing the evidenced performance pattern."#
                    ),
                )
            }
        }
    }

    fn trace_id(&self) -> &str {
        self.trace_id.as_deref().unwrap_or("unknown")
    }

    /// What the change is called, before its title is cut to a length.
    fn full_title(&self, title_length: usize) -> String {
        let for_service = self
            .service
            .as_deref()
            .map(|name| format!(" for {name}"))
            .unwrap_or_default();
        let title = short_title(&self.subject_title, title_length);
        match self.kind {
            SubjectKind::Instrumentation => {
                format!("chore(observability): add instrumentation for {title}")
            }
            SubjectKind::Logging => format!("chore(logging): improve logging hygiene{for_service}"),
            SubjectKind::Tracing => {
                format!("chore(tracing): improve tracing instrumentation{for_service}")
            }
            SubjectKind::Incident => format!("fix: {title}"),
            SubjectKind::Performance => format!("perf: {title}"),
        }
    }

    pub(super) fn pull_request_title(&self) -> String {
        match (self.private_texts(), self.kind) {
            (Some(texts), _) => texts.title.to_string(),
            (None, SubjectKind::Logging | SubjectKind::Tracing) => short_title(
                &self.full_title(PULL_REQUEST_TITLE_LENGTH),
                PULL_REQUEST_TITLE_LENGTH,
            ),
            (None, _) => self.full_title(PULL_REQUEST_TITLE_LENGTH),
        }
    }

    pub(super) fn commit_message(&self) -> String {
        if let Some(PrivateTexts { title, why, .. }) = self.private_texts() {
            return format!(
                r#"{title}

{why}
The investigation stays in OneUptime.

Automatically generated by OneUptime AI Agent."#
            );
        }
        let Self { subject_type, .. } = self;
        let for_service = self
            .service
            .as_deref()
            .map(|name| format!(" for {name}"))
            .unwrap_or_default();
        let trace_id = self.trace_id();
        let title = short_title(&self.subject_title, COMMIT_TITLE_LENGTH);
        match self.kind {
            SubjectKind::Instrumentation => {
                format!(
                    r#"chore(observability): add instrumentation for {title}

OneUptime AI's automated investigation of this {subject_type} was
inconclusive because the telemetry was insufficient. This commit adds the
missing logs/spans/metrics to the implicated code paths — no business
logic is changed.

Automatically generated by OneUptime AI Agent."#
                )
            }
            SubjectKind::Logging => {
                format!(
                    r#"chore(logging): improve logging hygiene{for_service}

Parameterized log messages, corrected severity levels, structured
exception recording, and reduced noise. Logging only — no business
logic is changed.

Automatically generated by OneUptime AI Agent."#
                )
            }
            SubjectKind::Tracing => {
                format!(
                    r#"chore(tracing): improve tracing instrumentation{for_service}

Added spans on uninstrumented operations, fixed span naming and
status/exception semantics, and stamped semantic-convention attributes.
Instrumentation only — no business logic is changed.

Automatically generated by OneUptime AI Agent."#
                )
            }
            SubjectKind::Incident => {
                format!(
                    r#"fix: {title}

Fixes the root cause identified by OneUptime AI's automated investigation
of this {subject_type}.

Automatically generated by OneUptime AI Agent."#
                )
            }
            SubjectKind::Performance => {
                format!(
                    r#"perf: {title}

Fixes a performance pattern detected deterministically in a production
trace's span tree by OneUptime.

Automatically generated by OneUptime AI Agent."#
                )
            }
        }
    }

    pub(super) fn pull_request_body(&self, summary: &str) -> String {
        if let Some(PrivateTexts {
            heading,
            why,
            review_note,
            ..
        }) = self.private_texts()
        {
            return format!(
                r#"## {heading}

{why} The investigation, and what it was about, stay in OneUptime: this description says only what the change does.

### Summary of Changes

{summary}

---

{review_note}

*This PR was automatically generated by [OneUptime AI Agent](https://oneuptime.com)*"#
            );
        }
        let Self {
            subject_type,
            subject_title,
            ..
        } = self;
        let service = self.service.as_deref().unwrap_or("Unknown");
        let kind = if subject_type.as_str() == "incident" {
            "Incident"
        } else {
            "Alert"
        };
        let analysis = cut(&self.analysis, ANALYSIS_LENGTH);
        let trace_id = self.trace_id();
        match self.kind {
            SubjectKind::Instrumentation => {
                format!(
                    r#"## Observability Improvement

This pull request was automatically generated by OneUptime AI Agent because OneUptime AI's automated investigation of a production {subject_type} was **inconclusive** — the available telemetry was insufficient to determine a root cause. The changes add the missing instrumentation (structured logs, spans, metrics) to the implicated code paths so the next investigation of a similar signal can reach a conclusion.

**{kind}:** {subject_title}
**Service:** {service}

### Why: the inconclusive investigation

{analysis}

### Summary of Changes

{summary}

---

> **Instrumentation only** — this PR must not change business logic. Review it before merging; nothing is merged automatically.

*This PR was automatically generated by [OneUptime AI Agent](https://oneuptime.com)*"#
                )
            }
            SubjectKind::Logging | SubjectKind::Tracing => {
                let service = self.service.as_deref().map_or_else(
                    || "this repository".to_string(),
                    |name| format!("the service **{name}**"),
                );
                if self.kind == SubjectKind::Logging {
                    format!(
                        r#"## Logging Improvement

This pull request was automatically generated by OneUptime AI Agent at a user's request. It improves the logging hygiene of {service}: parameterized messages (user data out of log text), corrected severity levels, structured exception recording, trace correlation, and less noise. It does **not** change business behavior.

### Summary of Changes

{summary}

---

> **Logging only** — this PR must not change business logic. Review it before merging; nothing is merged automatically.

*This PR was automatically generated by [OneUptime AI Agent](https://oneuptime.com)*"#
                    )
                } else {
                    format!(
                        r#"## Tracing Improvement

This pull request was automatically generated by OneUptime AI Agent at a user's request. It improves the tracing instrumentation of {service}: spans on uninstrumented operations, low-cardinality span names, correct status/exception recording, semantic-convention attributes, and context propagation across async boundaries. It does **not** change business behavior.

### Summary of Changes

{summary}

---

> **Instrumentation only** — this PR must not change business logic. Review it before merging; nothing is merged automatically.

*This PR was automatically generated by [OneUptime AI Agent](https://oneuptime.com)*"#
                    )
                }
            }
            SubjectKind::Incident => {
                format!(
                    r#"## Fix from Incident Analysis

This pull request was generated from an AI investigation — OneUptime's AI SRE investigated a production {subject_type}, and this PR attempts to fix the root cause its analysis identified.

**{kind}:** {subject_title}
**Service:** {service}

### Root cause analysis (the investigation's findings)

{analysis}

### Summary of Changes

{summary}

---

> **Generated from an AI investigation — review before merging.** The analysis above is AI-authored: verify the diagnosis matches this diff before approving the fix. Nothing is merged automatically.

*This PR was automatically generated by [OneUptime AI Agent](https://oneuptime.com)*"#
                )
            }
            SubjectKind::Performance => {
                format!(
                    r#"## Performance Fix from Trace Evidence

This pull request was generated from deterministic span-tree analysis of a production trace — no AI was involved in DETECTING the problem below; the AI agent only wrote the fix for it.

**Trace:** `{trace_id}`
**Service:** {service}

### Performance evidence (measured from the trace's spans)

{analysis}

### Summary of Changes

{summary}

---

> **Review before merging.** The evidence above is measured; the fix is AI-authored — verify the change actually batches/parallelizes/optimizes the implicated operations and nothing else before approving. Nothing is merged automatically.

*This PR was automatically generated by [OneUptime AI Agent](https://oneuptime.com)*"#
                )
            }
        }
    }
}
