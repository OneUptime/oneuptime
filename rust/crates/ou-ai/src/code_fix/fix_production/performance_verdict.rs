//! Whether a merged AI performance fix made its operation faster in production (Node's
//! `PerformanceFixVerdict`): the pure decisions behind the Performance check
//! ([`super::verifier`]), so every threshold is pinned by tests.
//!
//! A performance fix (`FixPerformance`) names one operation: the one a trace-latency insight
//! found slower, or the one a slow trace's finding slows - the parent of an N+1 or of siblings
//! that could run together, or the dominant span itself. Its p99 in the week before the merge is
//! the baseline; its p99 in the deployed fix - in the deploy's version when the service's
//! telemetry reports it, else after the rollout grace - is what shows whether the fix worked.
//!
//! Conservative both ways, because a p99 moves with the day's traffic: no verdict before the fix
//! has run a whole day on enough spans. Then a p99 at least a fifth lower is verified, one no
//! lower at all is regressed (the fix did not make it faster, and the insight that asked for it
//! reopens), and anything between is watched until the week is over, when it is unverifiable:
//! too little to tell a fix from a quieter week.

use chrono::{DateTime, Utc};
use serde_json::Value;

use super::check::FixProductionStatus;
use super::verdict::{
    capitalize, describe_count, describe_duration, fit_verdict, format_count, js_round, quote_name,
    watched_milliseconds, FixProductionVerdict, FIX_PRODUCTION_THRESHOLDS, HOUR_IN_MS,
};
use crate::change_impact::format_duration_ms;

/// When a performance fix counts (`PERFORMANCE_FIX_THRESHOLDS`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PerformanceFixThresholds {
    pub rollout_grace_minutes: i64,
    /// The least time a deployed fix runs before its p99 is compared.
    pub min_watch_hours: i64,
    /// The longest a deployed fix is watched; after it, it is decided either way.
    pub max_watch_days: i64,
    /// The window before the merge whose p99 is the baseline.
    pub baseline_days: i64,
    /// Spans each side needs before its p99 means anything: the trace-latency insight's own
    /// floor for a baseline it trusts.
    pub min_spans: u64,
    /// How much lower the p99 must be, as a fraction, to count as faster.
    pub min_improvement: f64,
}

/// The thresholds of a performance fix.
pub const PERFORMANCE_FIX_THRESHOLDS: PerformanceFixThresholds = PerformanceFixThresholds {
    rollout_grace_minutes: FIX_PRODUCTION_THRESHOLDS.rollout_grace_minutes,
    min_watch_hours: 24,
    max_watch_days: 7,
    baseline_days: 7,
    min_spans: 100,
    min_improvement: 0.2,
};

/// An operation's spans over a window, and their p99 (`PerformanceMeasure`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PerformanceMeasure {
    pub span_count: u64,
    pub p99_ms: f64,
}

/// The operation a trace's finding slows, as its spans are named (`operationOfFinding`): the
/// parent an N+1 or a run of sequential siblings sits under - what the pattern makes slow, and
/// what a fix that batches or parallelizes them makes fast - or the dominant span itself. None
/// when the finding names none (a parent it could not see).
pub fn operation_of_finding(finding: Option<&Value>) -> Option<String> {
    let finding = finding?;
    let name = if finding.get("findingType").and_then(Value::as_str) == Some("DominantSpan") {
        finding
            .get("implicatedSpans")
            .and_then(Value::as_array)
            .and_then(|spans| spans.first())
            .and_then(|span| span.get("name"))
    } else {
        finding.get("parentSpanName")
    };
    name.and_then(Value::as_str)
        .filter(|name| !name.trim().is_empty())
        .map(str::to_string)
}

/// What a summary calls the measured operation (`describeOperation`): its span name, quoted, or
/// the service's spans when it names none.
pub fn describe_operation(span_name: Option<&str>, service_name: Option<&str>) -> String {
    if let Some(span_name) = span_name.filter(|name| !name.is_empty()) {
        return quote_name(span_name);
    }
    match service_name.filter(|name| !name.is_empty()) {
        Some(service_name) => format!("the spans of {}", quote_name(service_name)),
        None => "the service's spans".to_string(),
    }
}

/// A baseline too thin to compare with (`decidePerformanceBaseline`): unverifiable at once,
/// before any deploy - no later check can add spans to the week before the merge.
pub fn decide_performance_baseline(
    baseline: PerformanceMeasure,
    operation_label: &str,
) -> Option<FixProductionVerdict> {
    let thresholds = PERFORMANCE_FIX_THRESHOLDS;
    if baseline.span_count >= thresholds.min_spans {
        return None;
    }
    Some(fit_verdict(FixProductionVerdict::new(
        FixProductionStatus::Unverifiable,
        format!(
            "{} ran {} in the {} days before the fix merged: too few to measure its p99 against.",
            capitalize(operation_label),
            describe_count(baseline.span_count as f64),
            thresholds.baseline_days
        ),
    )))
}

/// A deployed performance fix, measured (`decidePerformanceVerdict`): watching until it has run
/// a day on enough spans; then verified when its p99 is at least a fifth lower than the
/// baseline's, regressed when it is not lower at all, and watched until the week is over in
/// between, when it is unverifiable. `since_deploy` is none before the deployed fix is read
/// (too early to); `deploy_label` and `operation_label` are `describeDeploy`'s and
/// [`describe_operation`]'s words.
pub fn decide_performance_verdict(
    deployed_at: DateTime<Utc>,
    now: DateTime<Utc>,
    baseline: PerformanceMeasure,
    since_deploy: Option<PerformanceMeasure>,
    deploy_label: &str,
    operation_label: &str,
) -> FixProductionVerdict {
    let thresholds = PERFORMANCE_FIX_THRESHOLDS;
    let watched = watched_milliseconds(deployed_at, now, thresholds.rollout_grace_minutes);
    let is_over = watched >= thresholds.max_watch_days * 24 * HOUR_IN_MS;
    // Worded the same on every check, so a check that learns nothing writes nothing.
    let watching = |reason: &str| {
        fit_verdict(FixProductionVerdict::new(
            FixProductionStatus::Watching,
            format!(
                "{} shipped the fix. The p99 of {operation_label} was {} in the {} days before it merged; {reason}",
                capitalize(deploy_label),
                format_duration_ms(baseline.p99_ms),
                thresholds.baseline_days
            ),
        ))
    };
    let since = match since_deploy {
        Some(since) if watched >= thresholds.min_watch_hours * HOUR_IN_MS => since,
        _ => return watching("it is compared again once the fix has run for a day."),
    };
    if since.span_count < thresholds.min_spans {
        if is_over {
            return fit_verdict(FixProductionVerdict::new(
                FixProductionStatus::Unverifiable,
                format!(
                    "{} ran {} in the {} since {deploy_label} shipped the fix: too few to measure its p99.",
                    capitalize(operation_label),
                    describe_count(since.span_count as f64),
                    describe_duration(watched)
                ),
            ));
        }
        return watching("it has not run often enough since to compare.");
    }
    let ratio = if baseline.p99_ms > 0.0 {
        since.p99_ms / baseline.p99_ms
    } else {
        1.0
    };
    let since_words = format!(
        "in the {} since {deploy_label} shipped the fix ({} spans)",
        describe_duration(watched),
        format_count(since.span_count as f64)
    );
    if ratio <= 1.0 - thresholds.min_improvement {
        return fit_verdict(FixProductionVerdict::new(
            FixProductionStatus::Verified,
            format!(
                "The p99 of {operation_label} fell from {} to {} {since_words}.",
                format_duration_ms(baseline.p99_ms),
                format_duration_ms(since.p99_ms)
            ),
        ));
    }
    if ratio >= 1.0 {
        return fit_verdict(FixProductionVerdict::new(
            FixProductionStatus::Regressed,
            format!(
                "The p99 of {operation_label} is {} {since_words}, against {} in the {} days before it merged, so the fix did not make it faster.",
                format_duration_ms(since.p99_ms),
                format_duration_ms(baseline.p99_ms),
                thresholds.baseline_days
            ),
        ));
    }
    if is_over {
        return fit_verdict(FixProductionVerdict::new(
            FixProductionStatus::Unverifiable,
            format!(
                "The p99 of {operation_label} fell from {} to {} {since_words}: {}% faster, too little to tell the fix from a quieter week.",
                format_duration_ms(baseline.p99_ms),
                format_duration_ms(since.p99_ms),
                js_round((1.0 - ratio) * 100.0)
            ),
        ));
    }
    watching(&format!(
        "it is faster since, but not yet by {}%.",
        js_round(thresholds.min_improvement * 100.0)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;
    use serde_json::json;

    const BASELINE: PerformanceMeasure = PerformanceMeasure {
        span_count: 4200,
        p99_ms: 2400.0,
    };

    fn deployed_at() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-10-20T10:00:00.000Z")
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default()
    }

    /// `hours` of watched time after the rollout grace.
    fn watched(hours: f64) -> DateTime<Utc> {
        deployed_at()
            + Duration::minutes(PERFORMANCE_FIX_THRESHOLDS.rollout_grace_minutes)
            + Duration::milliseconds((hours * HOUR_IN_MS as f64) as i64)
    }

    fn decide(now: DateTime<Utc>, since: Option<PerformanceMeasure>) -> FixProductionVerdict {
        decide_with(now, since, BASELINE)
    }

    fn decide_with(
        now: DateTime<Utc>,
        since: Option<PerformanceMeasure>,
        baseline: PerformanceMeasure,
    ) -> FixProductionVerdict {
        decide_performance_verdict(
            deployed_at(),
            now,
            baseline,
            since,
            "version 2.3.2",
            "\"GET /orders\"",
        )
    }

    fn measure(span_count: u64, p99_ms: f64) -> Option<PerformanceMeasure> {
        Some(PerformanceMeasure { span_count, p99_ms })
    }

    fn verdict(status: FixProductionStatus, summary: &str) -> FixProductionVerdict {
        FixProductionVerdict::new(status, summary)
    }

    fn finding(overrides: Value) -> Value {
        let mut finding = json!({
            "findingType": "NPlusOneQuery",
            "headline": "N+1: 27x \"SELECT users\" under \"GET /orders\"",
            "parentSpanName": "GET /orders",
            "normalizedSpanName": "SELECT users",
            "implicatedSpans": [{ "spanId": "s1", "name": "SELECT users", "durationMs": 66 }],
        });
        if let (Some(finding), Some(overrides)) = (finding.as_object_mut(), overrides.as_object()) {
            for (key, value) in overrides {
                finding.insert(key.clone(), value.clone());
            }
        }
        finding
    }

    #[test]
    fn the_thresholds_are_pinned() {
        assert_eq!(
            PERFORMANCE_FIX_THRESHOLDS,
            PerformanceFixThresholds {
                rollout_grace_minutes: 10,
                min_watch_hours: 24,
                max_watch_days: 7,
                baseline_days: 7,
                min_spans: 100,
                min_improvement: 0.2,
            }
        );
    }

    #[test]
    fn a_finding_is_measured_by_the_operation_it_slows() {
        // An N+1, and sequential siblings: the parent they run under.
        assert_eq!(
            operation_of_finding(Some(&finding(json!({})))).as_deref(),
            Some("GET /orders")
        );
        assert_eq!(
            operation_of_finding(Some(&finding(json!({
                "findingType": "SequentialSiblings",
                "parentSpanName": "POST /checkout",
            }))))
            .as_deref(),
            Some("POST /checkout")
        );
        // A dominant span: itself, as its span is named.
        assert_eq!(
            operation_of_finding(Some(&finding(json!({
                "findingType": "DominantSpan",
                "parentSpanName": null,
                "normalizedSpanName": "GET /users/{n}",
                "implicatedSpans": [{ "spanId": "s9", "name": "GET /users/42", "durationMs": 1900 }],
            }))))
            .as_deref(),
            Some("GET /users/42")
        );
        // Without the span it slows: nothing.
        assert_eq!(operation_of_finding(None), None);
        assert_eq!(
            operation_of_finding(Some(&finding(json!({ "parentSpanName": null })))),
            None
        );
        assert_eq!(
            operation_of_finding(Some(&finding(json!({ "parentSpanName": "  " })))),
            None
        );
        assert_eq!(
            operation_of_finding(Some(&finding(json!({
                "findingType": "DominantSpan",
                "implicatedSpans": [],
            })))),
            None
        );
    }

    #[test]
    fn the_operation_is_quoted_and_a_whole_service_named_by_its_spans() {
        assert_eq!(
            describe_operation(Some("GET /orders"), None),
            "\"GET /orders\""
        );
        assert_eq!(
            describe_operation(None, Some("checkout")),
            "the spans of \"checkout\""
        );
        assert_eq!(describe_operation(None, None), "the service's spans");
    }

    #[test]
    fn fewer_than_100_spans_before_the_merge_is_unverifiable_at_once() {
        assert_eq!(
            decide_performance_baseline(
                PerformanceMeasure {
                    span_count: 12,
                    p99_ms: 900.0
                },
                "\"GET /orders\""
            ),
            Some(verdict(
                FixProductionStatus::Unverifiable,
                "\"GET /orders\" ran 12 times in the 7 days before the fix merged: too few to measure its p99 against."
            ))
        );
        assert_eq!(
            decide_performance_baseline(
                PerformanceMeasure {
                    span_count: 100,
                    p99_ms: 900.0
                },
                "\"GET /orders\""
            ),
            None
        );
    }

    #[test]
    fn a_deployed_fix_is_only_watched_in_its_first_day() {
        assert_eq!(
            decide(watched(23.9), None),
            verdict(
                FixProductionStatus::Watching,
                "Version 2.3.2 shipped the fix. The p99 of \"GET /orders\" was 2.4 s in the 7 days before it merged; it is compared again once the fix has run for a day."
            )
        );
        assert_eq!(
            decide(watched(23.9), measure(5000, 200.0)).status,
            FixProductionStatus::Watching
        );
    }

    #[test]
    fn a_p99_at_least_a_fifth_lower_after_a_day_is_verified() {
        assert_eq!(
            decide(watched(26.0), measure(1204, 310.0)),
            verdict(
                FixProductionStatus::Verified,
                "The p99 of \"GET /orders\" fell from 2.4 s to 310 ms in the 26 hours since version 2.3.2 shipped the fix (1,204 spans)."
            )
        );
        assert_eq!(
            decide(watched(24.0), measure(100, 1920.0)).status,
            FixProductionStatus::Verified
        );
    }

    #[test]
    fn a_p99_no_lower_at_all_is_regressed() {
        assert_eq!(
            decide(watched(26.0), measure(900, 2500.0)),
            verdict(
                FixProductionStatus::Regressed,
                "The p99 of \"GET /orders\" is 2.5 s in the 26 hours since version 2.3.2 shipped the fix (900 spans), against 2.4 s in the 7 days before it merged, so the fix did not make it faster."
            )
        );
        assert_eq!(
            decide(watched(30.0), measure(900, 2400.0)).status,
            FixProductionStatus::Regressed
        );
    }

    #[test]
    fn too_few_spans_since_are_watched_and_unverifiable_once_the_week_is_over() {
        assert_eq!(
            decide(watched(48.0), measure(99, 10.0)),
            verdict(
                FixProductionStatus::Watching,
                "Version 2.3.2 shipped the fix. The p99 of \"GET /orders\" was 2.4 s in the 7 days before it merged; it has not run often enough since to compare."
            )
        );
        assert_eq!(
            decide(watched(7.0 * 24.0), measure(1, 10.0)),
            verdict(
                FixProductionStatus::Unverifiable,
                "\"GET /orders\" ran once in the 7 days since version 2.3.2 shipped the fix: too few to measure its p99."
            )
        );
    }

    #[test]
    fn a_little_faster_is_watched_and_unverifiable_once_the_week_is_over() {
        assert_eq!(
            decide(watched(30.0), measure(3000, 2100.0)),
            verdict(
                FixProductionStatus::Watching,
                "Version 2.3.2 shipped the fix. The p99 of \"GET /orders\" was 2.4 s in the 7 days before it merged; it is faster since, but not yet by 20%."
            )
        );
        assert_eq!(
            decide(watched(7.0 * 24.0), measure(3000, 2100.0)),
            verdict(
                FixProductionStatus::Unverifiable,
                "The p99 of \"GET /orders\" fell from 2.4 s to 2.1 s in the 7 days since version 2.3.2 shipped the fix (3,000 spans): 13% faster, too little to tell the fix from a quieter week."
            )
        );
    }

    #[test]
    fn the_watch_s_words_do_not_change_from_one_check_to_the_next() {
        assert_eq!(decide(watched(20.0), None), decide(watched(1.0), None));
    }

    #[test]
    fn a_summary_never_outgrows_its_column() {
        let deploy = format!("version {}", "9".repeat(100));
        let operation = format!("\"{}\"", "x".repeat(400));
        let verdict = decide_performance_verdict(
            deployed_at(),
            watched(26.0),
            BASELINE,
            measure(1000, 100.0),
            &deploy,
            &operation,
        );
        assert!(verdict.summary.encode_utf16().count() <= 500);
    }

    #[test]
    fn verified_always_means_a_fifth_lower_on_enough_spans_after_a_day() {
        // A small deterministic generator in place of Node's seeded random.
        let mut state: u64 = 5094;
        let mut random = |below: u64| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (state >> 33) % below.max(1)
        };
        for _ in 0..2000 {
            let baseline = PerformanceMeasure {
                span_count: 100 + random(5000),
                p99_ms: (1 + random(10_000)) as f64,
            };
            let since = PerformanceMeasure {
                span_count: random(400),
                p99_ms: random(12_000) as f64,
            };
            let hours = random(8 * 24) as f64;
            let decided = decide_with(watched(hours), (hours >= 24.0).then_some(since), baseline);
            match decided.status {
                FixProductionStatus::Verified => {
                    assert!(hours >= 24.0);
                    assert!(since.span_count >= 100);
                    assert!(since.p99_ms <= baseline.p99_ms * 0.8);
                }
                FixProductionStatus::Regressed => {
                    assert!(hours >= 24.0);
                    assert!(since.span_count >= 100);
                    assert!(since.p99_ms >= baseline.p99_ms);
                }
                _ => {}
            }
            if hours >= 7.0 * 24.0 {
                assert_ne!(decided.status, FixProductionStatus::Watching);
            }
        }
    }
}
