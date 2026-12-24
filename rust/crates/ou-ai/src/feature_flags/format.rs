//! How `query_feature_flag_impact` writes what it compared: a flag's row, its variants, what is
//! said when nothing is found, and the citation
//! (`Common/Server/Utils/AI/Toolbox/FeatureFlagTools.ts`, #13214 / #15566).

use serde_json::{json, Value};

use super::attributes::{js_round, Comparison, VariantMetrics, Verdict};

/// Default maximum flags returned by `query_feature_flag_impact`.
pub const DEFAULT_FLAG_LIMIT: i64 = 20;
/// Maximum flags returned by `query_feature_flag_impact`.
pub const MAX_FLAG_LIMIT: i64 = 50;

/// A serialized row's fields in exact display order.
pub type Row = Vec<(&'static str, Value)>;

/// `roundPercent`: `numerator` of `denominator` as a percentage, to the hundredth.
pub fn round_percent(numerator: u64, denominator: u64) -> f64 {
    match denominator {
        0 => 0.0,
        _ => js_round(numerator as f64 / denominator as f64 * 10_000.0) / 100.0,
    }
}

/// A number as JavaScript writes it into JSON: a whole one without a decimal point.
pub fn js_number(number: f64) -> Value {
    match number.fract() == 0.0 && number.abs() < 9_007_199_254_740_992.0 {
        true => json!(number as i64),
        false => json!(number),
    }
}

/// An object as `JSON.stringify` writes it: fields in the order given.
pub fn object_text(fields: &[(&str, Value)]) -> String {
    let written: Vec<String> = fields
        .iter()
        .map(|(key, value)| format!("{}:{value}", Value::from(*key)))
        .collect();
    format!("{{{}}}", written.join(","))
}

/// One variant formatted as its flag's row lists it (`formatVariantRow`).
pub fn variant_text(variant: &VariantMetrics) -> String {
    let mut fields = vec![
        ("variant", json!(variant.variant)),
        ("spans", json!(variant.span_count)),
        ("errors", json!(variant.error_span_count)),
        (
            "errorRatePercent",
            js_number(round_percent(variant.error_span_count, variant.span_count)),
        ),
        (
            "p99Ms",
            js_number(js_round(variant.p99_latency_ms * 100.0) / 100.0),
        ),
        ("exceptions", json!(variant.exception_count)),
        (
            "exceptionRatePercent",
            js_number(round_percent(variant.exception_count, variant.span_count)),
        ),
    ];
    if let Some(sessions) = variant.rum_session_count {
        fields.push(("rumSessions", json!(sessions)));
        fields.push((
            "rumErrorSessions",
            json!(variant.rum_error_session_count.unwrap_or(0)),
        ));
    }
    object_text(&fields)
}

/// One flag comparison row (`formatComparisonRow`).
pub fn comparison_row(comparison: &Comparison) -> Row {
    let service = [&comparison.service_name, &comparison.service_id]
        .into_iter()
        .flatten()
        .find(|name| !name.is_empty())
        .map_or("project", String::as_str);
    let mut row: Row = vec![
        ("flagKey", json!(comparison.flag_key)),
        ("service", json!(service)),
    ];
    if let Some(id) = &comparison.service_id {
        row.push(("serviceId", json!(id)));
    }
    if let Some(provider) = &comparison.provider_name {
        row.push(("provider", json!(provider)));
    }
    row.push(("verdict", json!(comparison.verdict.as_str())));
    if let Some(baseline) = &comparison.baseline_variant {
        row.push(("baselineVariant", json!(baseline)));
    }
    if let Some(top) = comparison.regressions.first() {
        let error_rate = |metrics: &VariantMetrics| {
            json!(round_percent(metrics.error_span_count, metrics.span_count))
        };
        row.extend([
            ("suspectVariant", json!(top.suspect_variant)),
            ("signals", json!(top.signals)),
            ("reasons", json!(top.reasons)),
            (
                "errorRateBaselinePercent",
                error_rate(&top.baseline_metrics),
            ),
            ("errorRateSuspectPercent", error_rate(&top.suspect_metrics)),
            ("p99BaselineMs", json!(top.p99_baseline_ms)),
            ("p99SuspectMs", json!(top.p99_suspect_ms)),
        ]);
        if let Some(trace) = &top.suspect_metrics.sample_trace_id {
            row.push(("sampleTraceId", json!(trace)));
        }
    }
    let variants: Vec<String> = comparison.variants.iter().map(variant_text).collect();
    row.push(("variantCount", json!(comparison.variants.len())));
    row.push(("variants", json!(format!("[{}]", variants.join(",")))));
    row.push(("explanation", json!(comparison.explanation)));
    row
}

/// Singular/plural count (`1 flag`, `2 flags`).
pub fn counted(count: usize, one: &str, other: &str) -> String {
    match count {
        1 => format!("1 {one}"),
        count => format!("{count} {other}"),
    }
}

/// Citation title (`Feature flag impact (N flags, M regressions)`).
pub fn citation_title(comparisons: &[Comparison]) -> String {
    let regressions = comparisons
        .iter()
        .filter(|comparison| comparison.verdict == Verdict::Regression)
        .count();
    format!(
        "Feature flag impact ({}, {})",
        counted(comparisons.len(), "flag", "flags"),
        counted(regressions, "regression", "regressions")
    )
}

/// Empty-state text when no flag matches the query.
pub fn nothing_found(flag_key: Option<&str>, only_regressions: bool) -> String {
    match (flag_key, only_regressions) {
        (Some(flag_key), _) => format!(
            "No feature flag telemetry found for \"{flag_key}\" in the selected time range."
        ),
        (None, true) => {
            "No feature-flag-induced regressions detected in the selected time range.".to_owned()
        }
        (None, false) => {
            "No OpenTelemetry feature_flag.* telemetry found in the selected time range.".to_owned()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feature_flags::attributes::{compare_variants, CompareInput};

    fn cohort(variant: &str, spans: u64, errors: u64, p99: f64) -> VariantMetrics {
        VariantMetrics {
            variant: variant.to_owned(),
            span_count: spans,
            error_span_count: errors,
            p99_latency_ms: p99,
            ..VariantMetrics::default()
        }
    }

    #[test]
    fn the_citation_counts_the_flags_and_what_regressed() {
        let mut suspect = cohort("on", 100, 20, 400.0);
        suspect.sample_trace_id = Some("0af7651916cd43dd8448eb211c80319c".to_owned());
        suspect.rum_session_count = Some(3);
        let comparison = compare_variants(CompareInput {
            flag_key: "checkout-v2".to_owned(),
            variants: vec![cohort("off", 200, 2, 100.0), suspect],
            provider_name: Some("LaunchDarkly".to_owned()),
            service_id: Some("d5555555-5555-4555-8555-555555555555".to_owned()),
            service_name: Some("checkout".to_owned()),
            sensitivity_multiplier: 1.0,
        });
        assert_eq!(
            citation_title(&[comparison]),
            "Feature flag impact (1 flag, 1 regression)"
        );
    }

    #[test]
    fn empty_messages_and_counts_match_node() {
        assert_eq!(
            nothing_found(Some("checkout-v2"), true),
            "No feature flag telemetry found for \"checkout-v2\" in the selected time range."
        );
        assert_eq!(
            nothing_found(None, true),
            "No feature-flag-induced regressions detected in the selected time range."
        );
        assert_eq!(
            nothing_found(None, false),
            "No OpenTelemetry feature_flag.* telemetry found in the selected time range."
        );
        assert_eq!(counted(1, "flag", "flags"), "1 flag");
        assert_eq!(counted(0, "regression", "regressions"), "0 regressions");
        assert_eq!(round_percent(1, 3), 33.33);
        assert_eq!(round_percent(5, 0), 0.0);
    }
}
