//! AI Insights' feature flag regressions (Node's `FeatureFlagRegressionDetector`, #13214): over
//! the last hour, each flag of each service whose variant failed more, ran slower, threw more
//! or lost more RUM sessions to errors than the flag's baseline - its control, else its
//! healthiest busy variant - past the cohort comparison's sample floors, ratios and deltas
//! ([`crate::feature_flags`]). One insight per service, flag and variant; rolling the flag back
//! is the fix it names. Deterministic: no LLM.

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_model_hooks::js;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::llm_calls::{compare_ascii, is_valid_uuid, read_service_names};
use super::{
    DetectorContext, InsightCandidate, InsightDetector, FEATURE_FLAG_REGRESSION, SEVERITY_HIGH,
    SEVERITY_MEDIUM,
};
use crate::feature_flags::attributes::{
    format_latency_ms, format_rate_percent, js_round, Comparison, Regression, VariantMetrics,
    Verdict,
};
use crate::feature_flags::cohorts::{self, Request, ServiceFilter};
use crate::governance::untrusted_line;

/// The window the cohorts are read from (`FEATURE_FLAG_REGRESSION_WINDOW_MINUTES`).
pub const FEATURE_FLAG_REGRESSION_WINDOW_MINUTES: i64 = 60;
/// The most insights a scan files (`FEATURE_FLAG_REGRESSION_MAX_CANDIDATES_PER_SCAN`).
pub const FEATURE_FLAG_REGRESSION_MAX_CANDIDATES_PER_SCAN: usize = 10;
/// A suspect failing a tenth of its spans is High (`FEATURE_FLAG_REGRESSION_HIGH_ERROR_RATE`).
pub const FEATURE_FLAG_REGRESSION_HIGH_ERROR_RATE: f64 = 0.1;
/// A suspect throwing on a tenth of its spans is High
/// (`FEATURE_FLAG_REGRESSION_HIGH_EXCEPTION_RATE`).
pub const FEATURE_FLAG_REGRESSION_HIGH_EXCEPTION_RATE: f64 = 0.1;
/// A p99 three times the baseline's ... (`FEATURE_FLAG_REGRESSION_HIGH_P99_RATIO`)
pub const FEATURE_FLAG_REGRESSION_HIGH_P99_RATIO: f64 = 3.0;
/// ... and half a second slower is High (`FEATURE_FLAG_REGRESSION_HIGH_P99_DELTA_MS`).
pub const FEATURE_FLAG_REGRESSION_HIGH_P99_DELTA_MS: f64 = 500.0;

/// The longest text from telemetry an insight quotes (`MAX_QUOTED_TEXT_LENGTH`).
const MAX_QUOTED_TEXT_LENGTH: usize = 120;
/// The longest part of a fingerprint (`MAX_FINGERPRINT_SEGMENT_LENGTH`).
const MAX_FINGERPRINT_SEGMENT_LENGTH: usize = 80;

fn quoted(text: &str) -> String {
    untrusted_line(text, MAX_QUOTED_TEXT_LENGTH)
}

/// `codeSpan`: text a flag's telemetry chose, as an inline code span it cannot close.
fn code_span(text: &str) -> String {
    format!("`{}`", quoted(text).replace('`', "'"))
}

/// `normalizeFingerprintSegment`: lower case, each run of anything but `a-z0-9._-` one `_`, no
/// `_` at either end, at most 80 characters - `unknown` when nothing is left.
fn normalize_fingerprint_segment(value: &str) -> String {
    let lower = js::trim(value).to_lowercase();
    let mut cleaned = String::with_capacity(lower.len());
    let mut in_run = false;
    for c in lower.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-') {
            cleaned.push(c);
            in_run = false;
        } else if !in_run {
            cleaned.push('_');
            in_run = true;
        }
    }
    let cleaned = cleaned.trim_matches('_');
    if cleaned.is_empty() {
        return "unknown".to_string();
    }
    cleaned
        .chars()
        .take(MAX_FINGERPRINT_SEGMENT_LENGTH)
        .collect()
}

/// `buildFingerprint`: one insight per service, flag and suspect variant.
pub fn feature_flag_fingerprint(service_id: &str, flag_key: &str, suspect_variant: &str) -> String {
    let service = js::trim(service_id).to_lowercase();
    format!(
        "feature-flag-regression:{}:{}:{}",
        if service.is_empty() {
            "project"
        } else {
            service.as_str()
        },
        normalize_fingerprint_segment(flag_key),
        normalize_fingerprint_segment(suspect_variant)
    )
}

/// `severityFor`: two signals at once, a tenth of the suspect's spans failing or throwing, or a
/// p99 three times the baseline's and half a second slower, are High.
pub fn feature_flag_severity(regression: &Regression) -> &'static str {
    let severe_latency = regression.p99_ratio.is_some_and(|ratio| {
        ratio >= FEATURE_FLAG_REGRESSION_HIGH_P99_RATIO
            && regression.p99_delta_ms >= FEATURE_FLAG_REGRESSION_HIGH_P99_DELTA_MS
    });
    if regression.signals.len() >= 2
        || regression.error_rate_suspect >= FEATURE_FLAG_REGRESSION_HIGH_ERROR_RATE
        || regression.exception_rate_suspect >= FEATURE_FLAG_REGRESSION_HIGH_EXCEPTION_RATE
        || severe_latency
    {
        SEVERITY_HIGH
    } else {
        SEVERITY_MEDIUM
    }
}

/// `roundPercent`: `numerator` of `denominator` as a percentage, to the hundredth.
fn round_percent(numerator: u64, denominator: u64) -> f64 {
    if denominator == 0 {
        return 0.0;
    }
    js_round(numerator as f64 / denominator as f64 * 10_000.0) / 100.0
}

/// `toVariantEvidence`: what a cohort measured, as the insight keeps it.
fn variant_evidence(metrics: &VariantMetrics) -> Value {
    let number = ou_telemetry::inventory::js::js_number_value;
    let mut evidence = Map::new();
    evidence.insert("variant".to_string(), json!(quoted(&metrics.variant)));
    evidence.insert("spanCount".to_string(), json!(metrics.span_count));
    evidence.insert(
        "errorSpanCount".to_string(),
        json!(metrics.error_span_count),
    );
    evidence.insert(
        "errorRatePercent".to_string(),
        number(round_percent(metrics.error_span_count, metrics.span_count)),
    );
    evidence.insert(
        "p99LatencyMs".to_string(),
        number(js_round(metrics.p99_latency_ms * 100.0) / 100.0),
    );
    evidence.insert("exceptionCount".to_string(), json!(metrics.exception_count));
    evidence.insert(
        "exceptionRatePercent".to_string(),
        number(round_percent(metrics.exception_count, metrics.span_count)),
    );
    if let Some(sessions) = metrics.rum_session_count {
        evidence.insert("rumSessionCount".to_string(), json!(sessions));
        evidence.insert(
            "rumErrorSessionCount".to_string(),
            json!(metrics.rum_error_session_count.unwrap_or(0)),
        );
    }
    Value::Object(evidence)
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// `buildCandidate`: the insight a variant that regressed becomes. Every text from telemetry it
/// quotes is on one redacted line.
pub fn feature_flag_candidate(
    comparison: &Comparison,
    regression: &Regression,
    window_start: DateTime<Utc>,
    window_end: DateTime<Utc>,
) -> InsightCandidate {
    let raw_service_id = comparison
        .service_id
        .clone()
        .filter(|id| !id.is_empty())
        .unwrap_or_else(|| "project".to_string());
    let safe_service = quoted(
        comparison
            .service_name
            .as_deref()
            .filter(|name| !name.is_empty())
            .unwrap_or("A service"),
    );
    let safe_flag_key = quoted(&comparison.flag_key);
    let safe_suspect = quoted(&regression.suspect_variant);
    let safe_baseline = quoted(&regression.baseline_variant);
    let safe_provider = comparison
        .provider_name
        .as_deref()
        .filter(|name| !name.is_empty())
        .map(quoted);
    let baseline = &regression.baseline_metrics;
    let suspect = &regression.suspect_metrics;

    let mut lines = vec![
        format!(
            "**Feature flag {} degraded {safe_service} for variant {}**",
            code_span(&safe_flag_key),
            code_span(&safe_suspect)
        ),
        String::new(),
        format!("- Flag: {}", code_span(&safe_flag_key)),
        format!(
            "- Suspect variant: {} vs baseline {}",
            code_span(&safe_suspect),
            code_span(&safe_baseline)
        ),
    ];
    if let Some(provider) = &safe_provider {
        lines.push(format!("- Provider: {}", code_span(provider)));
    }
    lines.push(format!(
        "- Window: {} to {} ({FEATURE_FLAG_REGRESSION_WINDOW_MINUTES} minutes)",
        iso(window_start),
        iso(window_end)
    ));
    lines.push(String::new());
    lines.push("**Measured cohort degradation:**".to_string());
    lines.push(String::new());
    lines.extend(
        regression
            .reasons
            .iter()
            .map(|reason| format!("- {reason}")),
    );
    lines.push(String::new());
    lines.push(format!(
        "| Metric | Baseline ({}) | Suspect ({}) |",
        safe_baseline.replace('|', "/"),
        safe_suspect.replace('|', "/")
    ));
    lines.push("| --- | --- | --- |".to_string());
    lines.push(format!(
        "| Spans | {} | {} |",
        baseline.span_count, suspect.span_count
    ));
    lines.push(format!(
        "| Span error rate | {} | {} |",
        format_rate_percent(regression.error_rate_baseline),
        format_rate_percent(regression.error_rate_suspect)
    ));
    lines.push(format!(
        "| p99 latency | {} | {} |",
        format_latency_ms(regression.p99_baseline_ms),
        format_latency_ms(regression.p99_suspect_ms)
    ));
    lines.push(format!(
        "| Exceptions | {} ({}) | {} ({}) |",
        baseline.exception_count,
        format_rate_percent(regression.exception_rate_baseline),
        suspect.exception_count,
        format_rate_percent(regression.exception_rate_suspect)
    ));
    if let (Some(rum_baseline), Some(rum_suspect)) = (
        regression.rum_error_rate_baseline,
        regression.rum_error_rate_suspect,
    ) {
        lines.push(format!(
            "| RUM error sessions | {}/{} ({}) | {}/{} ({}) |",
            baseline.rum_error_session_count.unwrap_or(0),
            baseline.rum_session_count.unwrap_or(0),
            format_rate_percent(rum_baseline),
            suspect.rum_error_session_count.unwrap_or(0),
            suspect.rum_session_count.unwrap_or(0),
            format_rate_percent(rum_suspect)
        ));
    }
    lines.push(String::new());
    lines.push(format!(
        "Disabling or rolling back feature flag {} from variant {} to {} is usually the fastest mitigation.",
        code_span(&safe_flag_key),
        code_span(&safe_suspect),
        code_span(&safe_baseline)
    ));

    let sample_trace_id = suspect
        .sample_trace_id
        .clone()
        .filter(|trace| !trace.is_empty());
    let mut evidence = Map::new();
    evidence.insert("serviceId".to_string(), json!(raw_service_id));
    evidence.insert("flagKey".to_string(), json!(safe_flag_key));
    if let Some(provider) = &safe_provider {
        evidence.insert("providerName".to_string(), json!(provider));
    }
    evidence.insert("suspectVariant".to_string(), json!(safe_suspect));
    evidence.insert("baselineVariant".to_string(), json!(safe_baseline));
    evidence.insert("windowStartTime".to_string(), json!(iso(window_start)));
    evidence.insert("windowEndTime".to_string(), json!(iso(window_end)));
    evidence.insert("signals".to_string(), json!(regression.signals));
    evidence.insert("reasons".to_string(), json!(regression.reasons));
    evidence.insert("suspect".to_string(), variant_evidence(suspect));
    evidence.insert("baseline".to_string(), variant_evidence(baseline));
    if let Some(trace_id) = &sample_trace_id {
        evidence.insert("sampleTraceId".to_string(), json!(trace_id));
    }
    evidence.insert("variantCount".to_string(), json!(comparison.variants.len()));

    InsightCandidate {
        insight_type: FEATURE_FLAG_REGRESSION,
        fingerprint: feature_flag_fingerprint(
            &raw_service_id,
            &comparison.flag_key,
            &regression.suspect_variant,
        ),
        title: format!(
            "Feature flag \"{safe_flag_key}\" ({safe_suspect}) regressed {safe_service}"
        ),
        detail_markdown: lines.join("\n"),
        severity: feature_flag_severity(regression),
        evidence: json!({ "featureFlagRegression": Value::Object(evidence) }),
        service_name: Some(safe_service),
        resource_id: None,
        telemetry_service_id: is_valid_uuid(&raw_service_id)
            .then(|| Uuid::parse_str(&raw_service_id).ok())
            .flatten(),
        telemetry_exception_id: None,
        trace_id: sample_trace_id,
        metric_name: None,
    }
}

/// The insights of the comparisons that found a regression (`detect`'s ranking): each
/// service's flag's variant once, the most severe first, then by fingerprint, at most
/// [`FEATURE_FLAG_REGRESSION_MAX_CANDIDATES_PER_SCAN`].
pub fn feature_flag_candidates(
    comparisons: &[Comparison],
    window_start: DateTime<Utc>,
    window_end: DateTime<Utc>,
) -> Vec<InsightCandidate> {
    let mut seen = std::collections::HashSet::new();
    let mut ranked: Vec<(InsightCandidate, f64)> = Vec::new();
    for comparison in comparisons
        .iter()
        .filter(|comparison| comparison.verdict == Verdict::Regression)
    {
        for regression in &comparison.regressions {
            let candidate =
                feature_flag_candidate(comparison, regression, window_start, window_end);
            if !seen.insert(candidate.fingerprint.clone()) {
                continue;
            }
            ranked.push((candidate, regression.severity_score));
        }
    }
    ranked.sort_by(|(a, a_score), (b, b_score)| {
        b_score
            .total_cmp(a_score)
            .then_with(|| compare_ascii(&a.fingerprint, &b.fingerprint))
    });
    ranked
        .into_iter()
        .take(FEATURE_FLAG_REGRESSION_MAX_CANDIDATES_PER_SCAN)
        .map(|(candidate, _)| candidate)
        .collect()
}

/// Node's `FeatureFlagRegressionDetector`. Reads the project's spans, exceptions and RUM
/// sessions that carry a flag in ClickHouse.
#[derive(Debug, Clone, Copy, Default)]
pub struct FeatureFlagRegressionDetector;

#[async_trait]
impl InsightDetector for FeatureFlagRegressionDetector {
    fn insight_type(&self) -> &'static str {
        FEATURE_FLAG_REGRESSION
    }

    async fn detect(&self, ctx: &DetectorContext<'_>) -> Result<Vec<InsightCandidate>, String> {
        let Some(clickhouse) = ctx.clickhouse else {
            return Ok(Vec::new());
        };
        let window_end = ctx.now;
        let window_start =
            window_end - ChronoDuration::minutes(FEATURE_FLAG_REGRESSION_WINDOW_MINUTES);
        let project_id = ctx.project_id.to_string();
        let request = Request {
            project_id: &project_id,
            start: window_start,
            end: window_end,
            spans: ServiceFilter::every_service(),
            rum: Some(ServiceFilter::every_service()),
            flag_key: None,
        };
        // A cohort read that fails finds nothing this scan; the next one reads again.
        let read = match cohorts::read(clickhouse, &request).await {
            Ok(read) => read,
            Err(error) => {
                tracing::debug!(
                    project_id = %ctx.project_id,
                    %error,
                    "AI Insights: FeatureFlagRegressionDetector failed; returning no findings"
                );
                return Ok(Vec::new());
            }
        };
        let names = read_service_names(
            ctx.pool,
            ctx.project_id,
            &read.service_ids(),
            "FeatureFlagCohortAnalyzer",
        )
        .await;
        let compared = read.compare(&names, ctx.sensitivity_multiplier);
        Ok(feature_flag_candidates(
            &compared.comparisons,
            window_start,
            window_end,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feature_flags::attributes::{compare_variants, CompareInput};

    const SERVICE_ID: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    const TRACE_ID: &str = "4bf92f3577b34da6a3ce929d0e0e4736";

    struct Cohorts {
        flag_key: String,
        suspect_variant: String,
        baseline_errors: u64,
        suspect_errors: u64,
        baseline_p99: f64,
        suspect_p99: f64,
        suspect_exceptions: u64,
        sensitivity_multiplier: f64,
    }

    impl Default for Cohorts {
        fn default() -> Self {
            Self {
                flag_key: "checkout-v2".to_string(),
                suspect_variant: "true".to_string(),
                baseline_errors: 2,
                // 12%.
                suspect_errors: 60,
                baseline_p99: 150.0,
                // 6x.
                suspect_p99: 900.0,
                suspect_exceptions: 30,
                sensitivity_multiplier: 1.0,
            }
        }
    }

    fn regressed(cohorts: Cohorts) -> Comparison {
        compare_variants(CompareInput {
            flag_key: cohorts.flag_key,
            provider_name: Some("launchdarkly".to_string()),
            service_id: Some(SERVICE_ID.to_string()),
            service_name: Some("checkout-api".to_string()),
            sensitivity_multiplier: cohorts.sensitivity_multiplier,
            variants: vec![
                VariantMetrics {
                    variant: "false".to_string(),
                    span_count: 500,
                    error_span_count: cohorts.baseline_errors,
                    p99_latency_ms: cohorts.baseline_p99,
                    exception_count: 0,
                    ..VariantMetrics::default()
                },
                VariantMetrics {
                    variant: cohorts.suspect_variant,
                    span_count: 500,
                    error_span_count: cohorts.suspect_errors,
                    p99_latency_ms: cohorts.suspect_p99,
                    exception_count: cohorts.suspect_exceptions,
                    sample_trace_id: Some(TRACE_ID.to_string()),
                    ..VariantMetrics::default()
                },
            ],
        })
    }

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default()
    }

    #[test]
    fn a_variant_that_regressed_on_three_signals_is_one_high_insight() {
        let comparison = regressed(Cohorts::default());
        assert_eq!(comparison.verdict, Verdict::Regression);
        let end = at("2026-12-07T16:00:00Z");
        let start = end - ChronoDuration::minutes(FEATURE_FLAG_REGRESSION_WINDOW_MINUTES);
        let candidates = feature_flag_candidates(&[comparison], start, end);
        assert_eq!(candidates.len(), 1);
        let candidate = &candidates[0];
        assert_eq!(candidate.insight_type, "FeatureFlagRegression");
        assert_eq!(
            candidate.fingerprint,
            format!("feature-flag-regression:{SERVICE_ID}:checkout-v2:true")
        );
        assert_eq!(candidate.severity, "High");
        assert_eq!(
            candidate.telemetry_service_id,
            Uuid::parse_str(SERVICE_ID).ok()
        );
        assert_eq!(candidate.trace_id.as_deref(), Some(TRACE_ID));
        assert_eq!(
            candidate.title,
            "Feature flag \"checkout-v2\" (true) regressed checkout-api"
        );
        assert_eq!(candidate.service_name.as_deref(), Some("checkout-api"));
        assert_eq!(
            candidate.detail_markdown,
            "**Feature flag `checkout-v2` degraded checkout-api for variant `true`**\n\n- Flag: `checkout-v2`\n- Suspect variant: `true` vs baseline `false`\n- Provider: `launchdarkly`\n- Window: 2026-12-07T15:00:00.000Z to 2026-12-07T16:00:00.000Z (60 minutes)\n\n**Measured cohort degradation:**\n\n- span error rate 0.4% -> 12% (+11.6 pp, 30x, 60/500 spans)\n- p99 latency 150\u{a0}ms -> 900\u{a0}ms (+750\u{a0}ms, 6x)\n- exception rate 0% -> 6% (+6 pp, 30 exceptions)\n\n| Metric | Baseline (false) | Suspect (true) |\n| --- | --- | --- |\n| Spans | 500 | 500 |\n| Span error rate | 0.4% | 12% |\n| p99 latency | 150\u{a0}ms | 900\u{a0}ms |\n| Exceptions | 0 (0%) | 30 (6%) |\n\nDisabling or rolling back feature flag `checkout-v2` from variant `true` to `false` is usually the fastest mitigation."
        );
        assert_eq!(
            candidate.evidence,
            json!({ "featureFlagRegression": {
                "serviceId": SERVICE_ID,
                "flagKey": "checkout-v2",
                "providerName": "launchdarkly",
                "suspectVariant": "true",
                "baselineVariant": "false",
                "windowStartTime": "2026-12-07T15:00:00.000Z",
                "windowEndTime": "2026-12-07T16:00:00.000Z",
                "signals": ["error_rate", "p99_latency", "exception_rate"],
                "reasons": [
                    "span error rate 0.4% -> 12% (+11.6 pp, 30x, 60/500 spans)",
                    "p99 latency 150\u{a0}ms -> 900\u{a0}ms (+750\u{a0}ms, 6x)",
                    "exception rate 0% -> 6% (+6 pp, 30 exceptions)",
                ],
                "suspect": {
                    "variant": "true",
                    "spanCount": 500,
                    "errorSpanCount": 60,
                    "errorRatePercent": 12,
                    "p99LatencyMs": 900,
                    "exceptionCount": 30,
                    "exceptionRatePercent": 6,
                },
                "baseline": {
                    "variant": "false",
                    "spanCount": 500,
                    "errorSpanCount": 2,
                    "errorRatePercent": 0.4,
                    "p99LatencyMs": 150,
                    "exceptionCount": 0,
                    "exceptionRatePercent": 0,
                },
                "sampleTraceId": TRACE_ID,
                "variantCount": 2,
            }})
        );
    }

    #[test]
    fn one_moderate_signal_is_medium() {
        // 1% -> 4%, p99 flat, no exceptions.
        let comparison = regressed(Cohorts {
            baseline_errors: 5,
            suspect_errors: 20,
            suspect_p99: 160.0,
            suspect_exceptions: 0,
            ..Cohorts::default()
        });
        let end = at("2026-12-07T16:00:00Z");
        let candidates = feature_flag_candidates(&[comparison], end, end);
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].severity, "Medium");
        // A p99 three times the baseline's and half a second slower is High alone.
        let slow = regressed(Cohorts {
            baseline_errors: 5,
            suspect_errors: 5,
            baseline_p99: 300.0,
            suspect_p99: 1000.0,
            suspect_exceptions: 0,
            ..Cohorts::default()
        });
        assert_eq!(slow.regressions[0].signals, ["p99_latency"]);
        assert_eq!(feature_flag_severity(&slow.regressions[0]), "High");
    }

    #[test]
    fn a_detector_held_to_a_higher_bar_files_only_a_bigger_regression() {
        // 1% -> 4% of spans failing is 4x: a regression at the baseline bar of 2x, not at two and
        // a half times that bar.
        let moderate = |sensitivity_multiplier: f64| {
            regressed(Cohorts {
                baseline_errors: 5,
                suspect_errors: 20,
                suspect_p99: 160.0,
                suspect_exceptions: 0,
                sensitivity_multiplier,
                ..Cohorts::default()
            })
        };
        assert_eq!(moderate(1.0).verdict, Verdict::Regression);
        assert_eq!(moderate(2.5).verdict, Verdict::Healthy);
        // A bar that is no number is the baseline's.
        assert_eq!(moderate(f64::NAN).verdict, Verdict::Regression);
    }

    #[test]
    fn each_service_flag_and_variant_is_one_insight_the_most_severe_first() {
        let alpha = regressed(Cohorts {
            flag_key: "flag-alpha".to_string(),
            suspect_variant: "on".to_string(),
            ..Cohorts::default()
        });
        let beta = regressed(Cohorts {
            flag_key: "flag-beta".to_string(),
            suspect_variant: "on".to_string(),
            suspect_errors: 25,
            suspect_p99: 160.0,
            suspect_exceptions: 0,
            ..Cohorts::default()
        });
        let end = at("2026-12-07T16:00:00Z");
        let candidates = feature_flag_candidates(&[beta.clone(), alpha, beta], end, end);
        let fingerprints: Vec<&str> = candidates
            .iter()
            .map(|candidate| candidate.fingerprint.as_str())
            .collect();
        assert_eq!(
            fingerprints,
            [
                format!("feature-flag-regression:{SERVICE_ID}:flag-alpha:on"),
                format!("feature-flag-regression:{SERVICE_ID}:flag-beta:on"),
            ]
        );
        // A healthy flag files nothing.
        let healthy = regressed(Cohorts {
            suspect_errors: 2,
            suspect_p99: 150.0,
            suspect_exceptions: 0,
            ..Cohorts::default()
        });
        assert_eq!(healthy.verdict, Verdict::Healthy);
        assert!(feature_flag_candidates(&[healthy], end, end).is_empty());
    }

    #[test]
    fn at_most_ten_are_filed_and_untrusted_text_stays_on_its_line() {
        let comparisons: Vec<Comparison> = (0..FEATURE_FLAG_REGRESSION_MAX_CANDIDATES_PER_SCAN + 5)
            .map(|index| {
                regressed(Cohorts {
                    flag_key: format!("flag-`{index}`\n[injected](http://bad)"),
                    suspect_variant: format!("var|{index}"),
                    suspect_errors: 25 + index as u64 * 5,
                    ..Cohorts::default()
                })
            })
            .collect();
        let end = at("2026-12-07T16:00:00Z");
        let candidates = feature_flag_candidates(&comparisons, end, end);
        assert_eq!(
            candidates.len(),
            FEATURE_FLAG_REGRESSION_MAX_CANDIDATES_PER_SCAN
        );
        for candidate in &candidates {
            assert!(!candidate.title.contains('\n'), "{}", candidate.title);
            assert!(
                !candidate.detail_markdown.contains("``"),
                "{}",
                candidate.detail_markdown
            );
            assert!(candidate.detail_markdown.contains("| Suspect (var/"));
        }
    }

    #[test]
    fn a_fingerprint_keeps_only_what_a_fingerprint_may_hold() {
        assert_eq!(
            feature_flag_fingerprint(&SERVICE_ID.to_uppercase(), " Checkout V2!", "On|Off"),
            format!("feature-flag-regression:{SERVICE_ID}:checkout_v2:on_off")
        );
        assert_eq!(
            feature_flag_fingerprint("", "***", ""),
            "feature-flag-regression:project:unknown:unknown"
        );
        assert_eq!(
            normalize_fingerprint_segment(&"a".repeat(100)).len(),
            MAX_FINGERPRINT_SEGMENT_LENGTH
        );
        assert_eq!(round_percent(1, 3), 33.33);
        assert_eq!(round_percent(5, 0), 0.0);
    }

    #[test]
    fn a_rum_regression_is_in_the_table_and_the_evidence() {
        let comparison = compare_variants(CompareInput {
            flag_key: "new-nav".to_string(),
            provider_name: None,
            service_id: None,
            service_name: None,
            sensitivity_multiplier: 1.0,
            variants: vec![
                VariantMetrics {
                    variant: "control".to_string(),
                    rum_session_count: Some(100),
                    rum_error_session_count: Some(2),
                    ..VariantMetrics::default()
                },
                VariantMetrics {
                    variant: "treatment".to_string(),
                    rum_session_count: Some(100),
                    rum_error_session_count: Some(20),
                    ..VariantMetrics::default()
                },
            ],
        });
        let end = at("2026-12-07T16:00:00Z");
        let candidates = feature_flag_candidates(&[comparison], end, end);
        assert_eq!(candidates.len(), 1);
        let candidate = &candidates[0];
        assert_eq!(
            candidate.fingerprint,
            "feature-flag-regression:project:new-nav:treatment"
        );
        assert_eq!(candidate.telemetry_service_id, None);
        assert_eq!(candidate.trace_id, None);
        assert_eq!(
            candidate.title,
            "Feature flag \"new-nav\" (treatment) regressed A service"
        );
        assert!(candidate
            .detail_markdown
            .contains("| RUM error sessions | 2/100 (2%) | 20/100 (20%) |"));
        let evidence = &candidate.evidence["featureFlagRegression"];
        assert_eq!(evidence["serviceId"], "project");
        assert_eq!(evidence["suspect"]["rumSessionCount"], 100);
        assert_eq!(evidence["suspect"]["rumErrorSessionCount"], 20);
        assert!(evidence.get("providerName").is_none());
        assert!(evidence.get("sampleTraceId").is_none());
    }
}
