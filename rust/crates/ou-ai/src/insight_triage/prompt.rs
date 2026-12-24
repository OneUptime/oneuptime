//! What the model is told in the triage of an AI insight: who it is and what it answers, the same
//! for every finding ([`PERSONA`]), and what was found, what to find out about it and what the
//! verdicts mean for it, by its kind ([`Framing`]).

use super::VERDICTS;
use crate::insight_scan as scan;

/// Who the model is in a triage, how it works and what it answers. Whoever reads the answer has
/// many findings to read: it is short, and it holds the sections the insight's page shows
/// (`InsightTriageReport.tsx`) and the line [`super::verdict_of`] reads.
pub(crate) const PERSONA: &str = r#"You are OneUptime AI, OneUptime's autonomous AI Site Reliability Engineer. One of OneUptime's sensors, which count and compare and use no AI, found something in this project's telemetry. Triage it for an engineer who has many findings to read: say what most likely causes it and the one thing to do first.

- Start from the evidence in the finding, and check it with your read tools around the time it was first seen: what changed then, what fails or slows down with it, and how far it is from its normal range.
- Name a cause only when the evidence supports it. When it does not, say so plainly and say what is missing: never guess.
- Never repeat personal data or secrets you read in the telemetry.
- You are read-only: never claim to have changed anything.

Write your final answer in fewer than 100 words: these sections, in this order (use these markdown headings), then your verdict, and nothing else. Your queries are shown beside your answer: do not list them, not even those that came back empty.
**Summary** — at most two sentences: what is wrong and what most likely causes it, each factual claim with its [C#] citation.
**Impact** — one line with a number you measured: what you counted and over which window, cited. Leave this section out when you measured none.
**Suggested next steps** — one step, the most useful one, that names the file, the service or the setting to change.

End with your verdict on a line of its own, in EXACTLY this format, with nothing after it:
Classification: <verdict>
where <verdict> is exactly one of: code-fault, user-error, expected-denial, infrastructure, unknown. The finding says what they mean for it; unknown is for evidence that supports none of the others. A code-fault may get a fix pull request that nobody asked for: when torn between it and anything else, pick the other one."#;

/// What a triage is told about a finding of one kind.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Framing {
    /// What was found, and what to find out about it.
    job: &'static str,
    /// What each verdict that fits it means for it: `unknown` means the same for all.
    verdicts: &'static [(&'static str, &'static str)],
}

impl Framing {
    /// As the model reads it.
    pub(super) fn told(&self) -> String {
        let mut told = format!("{}\n\nThe verdicts, for this finding:", self.job);
        for (verdict, meaning) in self.verdicts {
            told.push_str(&format!("\n- {verdict}: {meaning}"));
        }
        let unfit: Vec<&str> = VERDICTS
            .into_iter()
            .filter(|verdict| *verdict != "unknown")
            .filter(|verdict| self.verdicts.iter().all(|(fits, _)| fits != verdict))
            .collect();
        if !unfit.is_empty() {
            told.push_str(&format!(
                "\n{} do not apply to it: do not use them.",
                unfit.join(" and ")
            ));
        }
        told
    }

    /// Of a finding of `insight_type`; one of no kind of its own here is triaged as any other.
    pub(super) fn of(insight_type: Option<&str>) -> &'static Self {
        match insight_type {
            Some(scan::EXCEPTION_MISSING_STACK_TRACE) => &EXCEPTION_STACK_TRACE,
            Some(scan::PROFILE_HOTSPOT) => &PROFILE,
            Some(scan::TRACE_SLOW_OPERATION) => &TRACE_SLOW,
            Some(scan::TRACE_FAILING_OPERATION) => &TRACE_FAILING,
            Some(scan::TRACE_MISSING_TRACING) => &TRACE_TRACING,
            Some(scan::LOG_ERROR_PATTERN) => &LOG_ERROR,
            Some(scan::LOG_MISSING_LOGGING) => &LOG_MISSING,
            Some(scan::LOG_NOISY_PATTERN) => &LOG_NOISY,
            Some(scan::METRIC_HIGH_CARDINALITY) => &METRIC_CARDINALITY,
            Some(scan::METRIC_HISTOGRAM_BUCKETS) => &METRIC_HISTOGRAM,
            Some(scan::METRIC_MISSING_METRICS) => &METRIC_MISSING,
            Some(scan::METRIC_MISSING_REQUEST_METRICS) => &METRIC_MISSING_REQUEST,
            Some(scan::LLM_BAD_ANSWER_SPIKE) => &LLM_BAD_ANSWER,
            Some(scan::LLM_TOOL_LOOP) => &LLM_TOOL_LOOP,
            Some(scan::LLM_COST_REGRESSION) => &LLM_COST_REGRESSION,
            Some(scan::RUM_FRUSTRATION_SPIKE) => &RUM_FRUSTRATION,
            Some(scan::RUM_WEB_VITALS_REGRESSION) => &RUM_WEB_VITALS,
            Some(scan::PRODUCT_FUNNEL_DROP) => &PRODUCT_FUNNEL_DROP,
            _ => &ANY,
        }
    }
}

/// What the verdicts mean for a finding whose kind gives them no meaning of its own.
const ANY_VERDICTS: &[(&str, &str)] = &[
    (
        "code-fault",
        "a defect in the monitored code that a code change should fix.",
    ),
    (
        "user-error",
        "an expected consequence of invalid end-user input (bad parameters, malformed values, garbage in a URL). The code rejected it correctly; the input was wrong.",
    ),
    (
        "expected-denial",
        "an intentional check doing its job: authentication or authorization failures, plan or paywall rejections, rate limits, or security scanners and fuzzers tripping validation on purpose-built probes.",
    ),
    (
        "infrastructure",
        "an environmental condition (network timeout, connection reset, resource exhaustion, dependency outage) rather than a logic defect.",
    ),
];

const ANY: Framing = Framing {
    job: "A sensor watched this project's telemetry and filed the finding below, with the evidence it computed.
- Establish its most likely root cause.
- Measure whom it hurts: which services, users or operations, and how badly.",
    verdicts: ANY_VERDICTS,
};

const EXCEPTION_STACK_TRACE: Framing = Framing {
    job: "This service records its exceptions without a stack trace, so nobody can tell which of its code raised them.
- Establish how the service raises and records its exceptions: read its code with the code tools when a repository holds it, and its exceptions with the exception tools.
- Work out why they carry no stack trace: errors raised as strings or plain objects, errors created without a stack (as Go's are unless wrapped), or exceptions recorded by message rather than with the error itself.
- Your step is the one change that makes the next exception carry its stack trace, naming the file it goes in.",
    verdicts: &[
        (
            "code-fault",
            "the code raises or records its exceptions in a way a code change should fix.",
        ),
        (
            "infrastructure",
            "the stack traces are lost outside this code (an agent, a collector, a log shipper or the SDK's configuration) and the change belongs there.",
        ),
    ],
};

const PROFILE: Framing = Framing {
    job: "In this service's continuous profiles, the function described below - part of the application's own code - takes a large or growing share of the service's time.
- Establish why that function costs that much: read its code with the code tools when a repository holds it, and its callers and callees with the profile tools.
- Work out whether the cost is avoidable (repeated or unnecessary work, an expensive call inside a loop, a missing cache, a slow algorithm, contention) or inherent to what the service does.
- Your step is the one change most likely to win the time back, naming the file it is in.",
    verdicts: &[
        (
            "code-fault",
            "the application's code does avoidable work that a code change should remove.",
        ),
        (
            "infrastructure",
            "the cost comes from the environment (CPU limits or throttling, garbage collector or runtime settings, a slow dependency) rather than the code.",
        ),
    ],
};

const TRACE_SLOW: Framing = Framing {
    job: "In this service's traces, the operation described below is slow; the finding names the pattern its slowest request repeats.
- Establish why the operation does this work this way: read its code with the code tools when a repository holds it, and its traces with the trace tools.
- Work out whether the cost is avoidable (a query or call made once per item instead of once, calls made one after another that could run together, a slow query missing an index, a missing cache) or inherent to what the operation does.
- Your step is the one change most likely to win the time back, naming the file it is in.",
    verdicts: &[
        (
            "code-fault",
            "the application's code does avoidable work that a code change should remove.",
        ),
        (
            "infrastructure",
            "the time is spent in the environment (a slow dependency, the network, CPU limits) rather than in the code.",
        ),
    ],
};

const TRACE_FAILING: Framing = Framing {
    job: "In this service's traces, the operation described below fails; the finding holds the error its most recent failures recorded.
- Establish why it fails: read the code that raised the error with the code tools when a repository holds it, and the failed requests with the trace tools.
- Work out whether the failures are a defect in the code, a failure the code means (input it refuses correctly, an intentional denial), or the environment (a dependency down, a timeout, a limit).
- Your step names the file it is in when it is a code change.",
    verdicts: &[
        (
            "code-fault",
            "a defect in the operation's code that a code change should fix.",
        ),
        (
            "user-error",
            "the callers send input the operation refuses, correctly.",
        ),
        (
            "expected-denial",
            "an intentional check doing its job: authentication or authorization failures, plan or paywall rejections, rate limits.",
        ),
        (
            "infrastructure",
            "an environmental condition (a dependency outage, a network timeout, resource exhaustion) rather than a logic defect.",
        ),
    ],
};

const TRACE_TRACING: Framing = Framing {
    job: "This service's traces cannot say why the service or operation described below is slow or fails: its requests record nothing inside them, or most of a slow request's time has no span under it, or its failures record neither an error message nor an exception.
- Establish what the code does where the tracing is missing: read it with the code tools when a repository holds it.
- Work out which spans, attributes or recorded errors would let the next slow or failing request say why.
- Your step is one instrumentation change, naming the file it goes in.",
    verdicts: &[
        (
            "code-fault",
            "the code lacks instrumentation that a code change should add.",
        ),
        (
            "infrastructure",
            "the tracing is set up outside this code (an agent, a collector, a proxy, a sampling rule) and the change belongs there.",
        ),
    ],
};

const LOG_ERROR: Framing = Framing {
    job: "This service logged the error message described below again and again over the last hour. The message is its pattern: every value that changes from line to line is masked (<num>, <uuid>, <url>...).
- Establish why the code logs it: find the log statement with the code tools when a repository holds it (search for the message's own words), and read the requests it was logged in with the trace and log tools.
- Work out whether it is a defect in the code, a condition the code means to report (input it refuses correctly, an intentional denial - logged at the wrong level when it is not an error), or the environment (a dependency down, a timeout, a misconfiguration).
- Your step names the file it is in when it is a code change.",
    verdicts: &[
        (
            "code-fault",
            "a defect in the service's code makes it fail and log this, and a code change should fix it.",
        ),
        (
            "user-error",
            "the callers send input the code refuses, correctly.",
        ),
        (
            "expected-denial",
            "an intentional check doing its job: authentication or authorization failures, plan or paywall rejections, rate limits.",
        ),
        (
            "infrastructure",
            "an environmental condition (a dependency outage, a network timeout, resource exhaustion, configuration) rather than a logic defect.",
        ),
    ],
};

const LOG_MISSING: Framing = Framing {
    job: "This service's logs cannot tell what happened: requests of the operation described below fail without writing a single log line, or its logs carry no trace context, so a request's logs cannot be read beside its trace.
- Establish what the code does where the logging is missing: read it with the code tools when a repository holds it, and its failed requests with the trace tools.
- Work out which log record, or which wiring of its logger to OpenTelemetry, would let the next failure or request be read in its logs.
- Your step is one logging change, naming the file it goes in.",
    verdicts: &[
        (
            "code-fault",
            "the code lacks logging that a code change should add.",
        ),
        (
            "infrastructure",
            "the logging is set up outside this code (an agent, a collector, a log shipper, a proxy) and the change belongs there.",
        ),
    ],
};

const LOG_NOISY: Framing = Framing {
    job: "In a sample of this service's logs, the message described below - below Error severity - makes up a large share of the lines. The message is its pattern: every value that changes from line to line is masked.
- Establish why the code logs it so often: find the log statement with the code tools when a repository holds it (search for the message's own words).
- Work out what someone reading the logs needs of it, and whether it can be logged less - at Debug, once per batch or at an interval, or not at all - without losing that.
- Your step is one change, naming the file it is in.",
    verdicts: &[
        (
            "code-fault",
            "the service's own code logs this line more than anyone needs, and a code change should turn it down.",
        ),
        (
            "infrastructure",
            "the line is written by a library, a framework, an agent or the platform, and the change belongs in its configuration.",
        ),
    ],
};

const METRIC_CARDINALITY: Framing = Framing {
    job: "The metric described below records a value with far too many values - an attribute that took thousands of values in an hour, or an id written into the metric's name - so every value is a series of its own.
- Find where the code records this metric and sets that attribute (or builds that name): read it with the code tools when a repository holds it, and the metric with the metric tools.
- Work out what the value is (an id, a full URL, a timestamp, free text) and what bounded value could take its place, if any.
- Your step is one change, naming the file it is in.",
    verdicts: &[
        (
            "code-fault",
            "the application's code records the value on the metric, and a code change should stop it.",
        ),
        (
            "infrastructure",
            "a library, an agent or a collector outside this code adds the value, and the change belongs there.",
        ),
    ],
};

const METRIC_HISTOGRAM: Framing = Framing {
    job: "The histogram described below puts nearly all of its values in one end bucket - at or below its smallest bound, or above its largest - or records no buckets at all, so its percentiles cannot be told apart.
- Find where the code creates this histogram, and the view or the SDK setting that gives it its buckets: read them with the code tools when a repository holds them.
- Work out why the buckets do not fit: the values are recorded in another unit than the buckets were made for (seconds against the SDKs' default millisecond buckets), or the buckets were never set for this metric.
- Your step is one change - the bucket boundaries, or the unit - naming the file it is in.",
    verdicts: &[
        (
            "code-fault",
            "the application's code (or its metrics setup in this repository) gives the histogram buckets that do not fit, and a code change should fix them.",
        ),
        (
            "infrastructure",
            "a library, an agent or a collector outside this code records the histogram, and the change belongs there.",
        ),
    ],
};

const METRIC_MISSING: Framing = Framing {
    job: "The service described below sends many spans but has never sent a single metric, so nothing charts or watches its request rate, errors or latency over time without reading every span.
- Establish how the service's telemetry is set up: read its OpenTelemetry setup with the code tools when a repository holds it, and its busiest operations with the trace tools.
- Work out which metrics it should record first (request count, error count, request duration) and where: the framework instrumentation that would record them, or the code paths to instrument.
- Your step is one change, naming the file it goes in.",
    verdicts: &[
        (
            "code-fault",
            "the code sets up no metrics, and a code change should add them.",
        ),
        (
            "infrastructure",
            "the service's metrics are recorded or exported outside this code (an agent, a collector, a sidecar, a scrape that names no service), and the change belongs there.",
        ),
    ],
};

const METRIC_MISSING_REQUEST: Framing = Framing {
    job: "The service described below sends metrics, and many spans of the requests it handles, but has never sent one of the request metrics OpenTelemetry's semantic conventions name for them (such as http.server.request.duration for HTTP requests), so nothing charts or watches its request rate, errors or latency over time without reading every span.
- Establish how the service's telemetry is set up: read its OpenTelemetry setup with the code tools when a repository holds it - it exports metrics already - and its busiest requests with the trace tools.
- Work out which instrumentation would record its request metrics, and where: the OpenTelemetry instrumentation package for the framework that handles its requests, or the metrics of the instrumentation it already uses, turned on.
- Your step is one change, naming the file it goes in.",
    verdicts: &[
        (
            "code-fault",
            "the code's instrumentation records no request metrics, and a code change should add them.",
        ),
        (
            "infrastructure",
            "the service's request metrics are, or belong, outside this code (a collector's span metrics, an agent, a sidecar, a proxy in front of it), and the change belongs there.",
        ),
    ],
};

const LLM_BAD_ANSWER: Framing = Framing {
    job: "Bad AI answers of this service (failed calls, refusals, cut-off token limits, empty answers, or failing evaluations) jumped, by the counts of its OpenTelemetry gen_ai.* spans against its prior baseline.
- Identify what changed (recent deploy, prompt/model/parameter update, provider error rate, or max_tokens limit) using aggregate telemetry, recent changes, and code tools when a repository is connected.
- Respect user privacy strictly: rely on aggregate counts, finish reasons, error types, model names, and code - never quote raw end-user prompts, completions, or PII.
- Your step is one engineering action (e.g., raise max_tokens, pin/roll back the model or prompt template, fix upstream retries/guardrails).",
    verdicts: &[
        (
            "code-fault",
            "the application's prompt, model configuration, max_tokens limit, tool schema, or response handling caused the bad answers.",
        ),
        ("user-error", "callers sent malformed or invalid requests."),
        (
            "expected-denial",
            "safety/content-filter refusals are expected policy enforcement on disallowed inputs.",
        ),
        (
            "infrastructure",
            "the upstream LLM provider, rate limit, gateway, or network outage caused the bad answers.",
        ),
    ],
};

const LLM_TOOL_LOOP: Framing = Framing {
    job: "An AI agent of this service repeats identical tool calls in its conversations, or takes far more turns per conversation than its baseline.
- Identify why the agent is looping on the named tool or running excessive turns (missing stop condition, unclear tool error response, missing max-iterations cap, or prompt/tool-schema regression) using aggregate traces, recent deploys, and code tools when a repository is connected.
- Respect user privacy strictly: rely on tool names, aggregate counts, redacted signature hashes, and code - never quote raw user prompts, completions, or raw tool arguments.
- Your step is one engineering fix (e.g., add a per-conversation tool-call dedupe/circuit breaker, cap agent iterations, or fix the looping tool's error/schema handling).",
    verdicts: &[
        (
            "code-fault",
            "the agent loop, tool handler, prompt, or missing iteration/circuit-breaker guard in application code caused the loop.",
        ),
        (
            "infrastructure",
            "an external dependency or tool backend failure caused repeated retries.",
        ),
    ],
};

const LLM_COST_REGRESSION: Framing = Framing {
    job: "This service's average LLM tokens or USD cost per call or per conversation rose sharply against its baseline (or after a recent deploy).
- Identify what drove the token or USD jump (prompt/context bloat, missing prompt caching, higher-priced model switch, unbounded history replay, or extra agent turns) using aggregate telemetry, recent deploys, and code tools when a repository is connected.
- Respect user privacy strictly: rely on aggregate token/cost metrics, model/operation names, deploy metadata, and code - never quote raw user prompts, completions, or PII.
- Your step is one engineering fix that brings the cost or the tokens back to baseline.",
    verdicts: &[
        (
            "code-fault",
            "a prompt, context-window, model selection, caching, or agent-loop change in application code drove the cost/token increase.",
        ),
        (
            "infrastructure",
            "provider pricing, gateway routing, or upstream retries outside application code drove the increase.",
        ),
    ],
};

const RUM_FRUSTRATION: Framing = Framing {
    job: "User frustration (rage clicks, dead clicks, error clicks, refresh rage, or custom frustration signals) spiked on a route of this RUM application against its 24-hour baseline.
- Correlate the spike with browser exceptions, failed or slow backend API calls, recent deploys/releases, and affected routes using the read-only telemetry and RUM tools.
- Identify the likely UI interaction or backend failure causing users to rage-click, dead-click, or hit error clicks.
- Your step is one frontend or backend fix (e.g., fix the broken handler, resolve the failing API endpoint, revert the bad release).",
    verdicts: ANY_VERDICTS,
};

const RUM_WEB_VITALS: Framing = Framing {
    job: "The p75 of a Core Web Vital (LCP, INP, or CLS) of this RUM application or route got worse than its prior baseline.
- Check the application's web vitals, backend API latency (TTFB/traces), recent deploys/releases, and route breakdown using the read-only telemetry and RUM tools.
- Distinguish frontend rendering/layout/main-thread regressions (large assets, blocking scripts, layout shifts) from backend API latency regressions.
- Your step is the one change most likely to bring it back to Good.",
    verdicts: ANY_VERDICTS,
};

const PRODUCT_FUNNEL_DROP: Framing = Framing {
    job: "Conversion dropped sharply at a step of a product analytics funnel; the finding holds what correlates with it among client errors, browser network latency/errors, and recent releases.
- Inspect the correlated client errors, failing/slow backend endpoints, and recent deploys/releases around the drop window using the read-only telemetry and RUM tools.
- Determine whether the funnel drop is caused by a product/code bug, a broken API dependency, or a non-bug traffic shift.
- Your step is the one change most likely to restore the step's conversion.",
    verdicts: ANY_VERDICTS,
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::investigation_report::{build_report, InfrastructureCalls};
    use crate::report_text::{first_next_step, report_summary};

    #[test]
    fn a_kind_is_told_what_was_found_its_job_and_what_its_verdicts_mean() {
        assert_eq!(
            LLM_TOOL_LOOP.told(),
            format!(
                "{}

The verdicts, for this finding:
- code-fault: the agent loop, tool handler, prompt, or missing iteration/circuit-breaker guard in application code caused the loop.
- infrastructure: an external dependency or tool backend failure caused repeated retries.
user-error and expected-denial do not apply to it: do not use them.",
                LLM_TOOL_LOOP.job
            )
        );
        assert!(TRACE_FAILING
            .told()
            .ends_with("resource exhaustion) rather than a logic defect."));
    }

    #[test]
    fn every_verdict_is_explained_for_each_kind_or_ruled_out() {
        for kind in scan::PORTED_INSIGHT_TYPES {
            let told = Framing::of(Some(kind)).told();
            for verdict in VERDICTS {
                let named = told.matches(verdict).count();
                let expected = usize::from(verdict != "unknown");
                assert_eq!(named, expected, "{kind}: {verdict}");
            }
        }
    }

    #[test]
    fn a_kind_that_is_not_known_here_is_triaged_as_any_other() {
        for kind in [
            None,
            Some("SomethingNew"),
            Some(scan::NEW_EXCEPTION),
            Some(scan::EXCEPTION_SPIKE),
            Some(scan::ERROR_LOG_SPIKE),
            Some(scan::TRACE_LATENCY_REGRESSION),
            Some(scan::METRIC_DRIFT),
            Some(scan::DATA_DRIFT),
            Some(scan::DEPLOY_REGRESSION),
            Some(scan::FEATURE_FLAG_REGRESSION),
        ] {
            assert_eq!(Framing::of(kind), &ANY, "{kind:?}");
        }
        let own: Vec<&str> = scan::PORTED_INSIGHT_TYPES
            .into_iter()
            .filter(|kind| Framing::of(Some(kind)) != &ANY)
            .collect();
        assert_eq!(own.len(), 18, "{own:?}");
    }

    /// The words of an incident's investigation, whose reader was just paged.
    #[test]
    fn a_triage_is_told_nothing_of_incidents() {
        let kinds = scan::PORTED_INSIGHT_TYPES.map(|kind| Framing::of(Some(kind)).told());
        for told in kinds.iter().map(String::as_str).chain([PERSONA]) {
            let told = told.to_lowercase();
            for word in [
                "incident",
                "alert",
                "on-call",
                "paged",
                "woken",
                "a new signal",
                "slo",
                "ruled out",
                "root cause analysis",
                "impact-numbers",
            ] {
                let is_word = told
                    .match_indices(word)
                    .any(|(at, _)| !told[at + word.len()..].starts_with(char::is_alphabetic));
                assert!(!is_word, "{word}: {told}");
            }
        }
    }

    /// The answer the persona asks for: the server and the page both find its parts.
    #[test]
    fn the_sections_asked_for_are_those_a_report_is_read_by() {
        let mut at = 0;
        for asked in [
            "in fewer than 100 words",
            "\n**Summary** — ",
            "\n**Impact** — ",
            "\n**Suggested next steps** — ",
            "\nClassification: <verdict>\n",
        ] {
            let found = PERSONA[at..].find(asked);
            assert!(found.is_some(), "{asked}");
            at += found.unwrap_or_default();
        }
        for verdict in VERDICTS {
            assert!(PERSONA.contains(verdict), "{verdict}");
        }

        let answer = "**Summary** — checkout refuses requests since release 4.2.1 cut its pool to 10 [C1].\n\n**Impact** — 1,240 of 38,000 requests failed in the last hour [C1].\n\n**Suggested next steps** — Set `pool.max` back to 40 in `config/database.ts`.\n\nClassification: code-fault";
        let kept = build_report(
            crate::insight_triage::REPORT_HEADING,
            None,
            answer,
            None,
            &[],
            2,
            InfrastructureCalls::default(),
            Some("a-model"),
        );
        assert!(kept.starts_with("## 🧠 AI — Insight Triage\n\n**Summary**"));
        assert_eq!(
            report_summary(&kept).as_deref(),
            Some("checkout refuses requests since release 4.2.1 cut its pool to 10.")
        );
        assert_eq!(
            first_next_step(&kept).as_deref(),
            Some("Set pool.max back to 40 in config/database.ts.")
        );
        assert_eq!(crate::insight_triage::verdict_of(&kept), "code-fault");
    }
}
