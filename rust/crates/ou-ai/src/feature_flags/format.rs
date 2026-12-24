//! How `query_feature_flag_impact` writes what it compared: a flag's row, its variants, and what
//! is said when nothing is found
//! (`Common/Server/Utils/AI/Toolbox/FeatureFlagTools.ts`, #13214 / #15566).

use serde_json::{json, Value};

use super::attributes::{js_round, Comparison, VariantMetrics};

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

    #[test]
    fn what_is_said_when_nothing_is_found_names_what_was_asked() {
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
        assert_eq!(round_percent(1, 3), 33.33);
        assert_eq!(round_percent(5, 0), 0.0);
    }
}
