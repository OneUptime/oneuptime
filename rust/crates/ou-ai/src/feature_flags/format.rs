//! Formatting and serialization for `query_feature_flag_impact`
//! (`Common/Server/Utils/AI/Toolbox/FeatureFlagTools.ts`, #13214 / #15566).
//!
//! Shared between OneUptime AI's toolbox (`ou-ai`) and the MCP server (`ou-mcp`) so both
//! render identical rows, variant summaries, empty-state messages, and citations.

use ou_sandbox::js::utf16::{utf16_len, utf16_slice};
use ou_sandbox::js::value::number_to_js_string;
use serde_json::{json, Value};

use super::attributes::{js_round, Comparison, VariantMetrics, Verdict};
use crate::{RedactionOptions, ToolResultSerializer};

/// Default maximum flags returned by `query_feature_flag_impact`.
pub const DEFAULT_FLAG_LIMIT: i64 = 20;
/// Maximum flags returned by `query_feature_flag_impact`.
pub const MAX_FLAG_LIMIT: i64 = 50;

const MAX_ROWS: usize = 50;
const MAX_FIELD_LENGTH: usize = 4_000;
const MAX_PAYLOAD_BYTES: usize = 64 * 1024;

/// A serialized row's fields in exact display order.
pub type Row = Vec<(&'static str, Value)>;

/// Redaction options hiding secrets, personal data, and security observables.
pub const HIDE_ALL: RedactionOptions = RedactionOptions {
    keep_security_observables: false,
};

/// Result formatted as Node's `ToolResultSerializer` writes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SerializedFeatureFlagResult {
    pub text: String,
    pub row_count: usize,
    pub redaction_count: usize,
    pub is_truncated: bool,
}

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

fn value_text(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number.as_f64().map_or_else(
            || number.to_string(),
            |n| match number.as_i64() {
                Some(whole) => whole.to_string(),
                None => number_to_js_string(n),
            },
        ),
        Value::Object(_) | Value::Array(_) => value.to_string(),
    }
}

fn cut_to_payload(text: &str) -> String {
    if text.len() <= MAX_PAYLOAD_BYTES {
        return text.to_owned();
    }
    String::from_utf8_lossy(&text.as_bytes()[..MAX_PAYLOAD_BYTES]).into_owned()
}

/// Serializes comparison rows as Node's `ToolResultSerializer.serializeRows` writes them.
pub fn serialize_rows(rows: &[Row], redaction: RedactionOptions) -> SerializedFeatureFlagResult {
    let shown = rows.len().min(MAX_ROWS);
    let mut is_truncated = rows.len() > MAX_ROWS;
    let mut redaction_count = 0;
    let mut lines: Vec<String> = Vec::with_capacity(shown);
    for row in &rows[..shown] {
        let mut parts: Vec<String> = Vec::with_capacity(row.len());
        for (key, value) in row {
            let raw = value_text(value);
            if raw.is_empty() {
                continue;
            }
            let redacted = ToolResultSerializer::redact_field_and_omit_embedded_data(
                &raw,
                redaction,
                Some(key),
            );
            redaction_count += redacted.redaction_count;
            if utf16_len(&redacted.text) <= MAX_FIELD_LENGTH {
                parts.push(format!("{key}={}", redacted.text));
            } else {
                is_truncated = true;
                parts.push(format!(
                    "{key}={}\u{2026} [truncated]",
                    utf16_slice(&redacted.text, 0, MAX_FIELD_LENGTH)
                ));
            }
        }
        lines.push(format!("- {}", parts.join(" | ")));
    }

    let mut bytes: usize =
        lines.iter().map(String::len).sum::<usize>() + lines.len().saturating_sub(1);
    let mut text = if bytes > MAX_PAYLOAD_BYTES {
        is_truncated = true;
        while lines.len() > 1 && bytes > MAX_PAYLOAD_BYTES {
            bytes -= lines.pop().map_or(0, |line| line.len() + 1);
        }
        format!(
            "{}\n\u{2026} [payload truncated]",
            cut_to_payload(&lines.join("\n"))
        )
    } else {
        lines.join("\n")
    };
    if rows.is_empty() {
        text = "(no rows found)".to_owned();
    }
    if rows.len() > MAX_ROWS {
        text.push_str(&format!(
            "\n\u{2026} [showing the first {MAX_ROWS} of {} rows; narrow the query \u{2014} a shorter time range or more filters \u{2014} to see the rest]",
            rows.len()
        ));
    }
    SerializedFeatureFlagResult {
        text,
        row_count: rows.len(),
        redaction_count,
        is_truncated,
    }
}

/// Serializes free text as Node's `ToolResultSerializer.serializeText` writes it.
pub fn serialize_text(text: &str, row_count: usize) -> SerializedFeatureFlagResult {
    let redacted = ToolResultSerializer::redact_and_omit_embedded_data(text, HIDE_ALL);
    let is_truncated = redacted.text.len() > MAX_PAYLOAD_BYTES;
    let text = if is_truncated {
        format!(
            "{}\u{2026} [payload truncated]",
            cut_to_payload(&redacted.text)
        )
    } else if redacted.text.is_empty() {
        "(no data found)".to_owned()
    } else {
        redacted.text
    };
    SerializedFeatureFlagResult {
        text,
        row_count,
        redaction_count: redacted.redaction_count,
        is_truncated,
    }
}

/// Formats comparisons (already filtered and truncated) into serialized text and citation.
pub fn format_comparisons(
    comparisons: &[Comparison],
    flag_key: Option<&str>,
    only_regressions: bool,
    was_truncated: bool,
) -> (SerializedFeatureFlagResult, String) {
    let mut serialized = if comparisons.is_empty() {
        serialize_text(&nothing_found(flag_key, only_regressions), 0)
    } else {
        let rows: Vec<Row> = comparisons.iter().map(comparison_row).collect();
        serialize_rows(&rows, HIDE_ALL)
    };
    serialized.is_truncated |= was_truncated;
    let citation = citation_title(comparisons);
    (serialized, citation)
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
    fn comparison_row_and_serializer_match_node_format() {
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
        let (serialized, citation) = format_comparisons(&[comparison], None, false, false);
        assert_eq!(citation, "Feature flag impact (1 flag, 1 regression)");
        assert_eq!(serialized.row_count, 1);
        assert!(!serialized.is_truncated);
        for part in [
            "flagKey=checkout-v2 | service=checkout | ",
            " | provider=LaunchDarkly | verdict=regression | baselineVariant=off | suspectVariant=on | signals=[\"error_rate\",\"p99_latency\"] | ",
            " | errorRateBaselinePercent=1 | errorRateSuspectPercent=20 | p99BaselineMs=100 | p99SuspectMs=400 | ",
            " | variantCount=2 | variants=[{\"variant\":\"off\",\"spans\":200,\"errors\":2,\"errorRatePercent\":1,\"p99Ms\":100,\"exceptions\":0,\"exceptionRatePercent\":0},{\"variant\":\"on\",\"spans\":100,\"errors\":20,\"errorRatePercent\":20,\"p99Ms\":400,\"exceptions\":0,\"exceptionRatePercent\":0,\"rumSessions\":3,\"rumErrorSessions\":0}] | ",
        ] {
            assert!(
                serialized.text.contains(part),
                "{part} not in {}",
                serialized.text
            );
        }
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

#[cfg(test)]
#[path = "format_tests.rs"]
mod coverage_tests;
