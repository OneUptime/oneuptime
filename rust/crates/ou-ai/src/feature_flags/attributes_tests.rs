use serde_json::json;

use super::{
    compare_variants, evaluations_in_attributes, evaluations_in_span, format_latency_ms,
    format_rate_percent, latency_percentile_ms, CompareInput, VariantMetrics, Verdict,
};

#[test]
fn feature_flag_attributes_and_comparison_cover_all_signals_and_edges() {
    // OTLP KeyValue array, stringified JSON, nested objects with OTLP AnyValue variants,
    // control chars / whitespace sanitization, feature_flags JSON map, and span events inheritance.
    let otlp_kv = json!([
        { "key": "feature_flag.key", "value": { "stringValue": "checkout\t\n\x01_v2" } },
        { "key": "feature_flag.result.variant", "value": { "boolValue": true } },
        { "key": "feature_flag.provider.name", "value": { "stringValue": "LaunchDarkly" } },
        { "key": "feature_flags.num_flag", "value": { "intValue": 42 } },
        { "key": "feature_flags.dbl_flag", "value": { "doubleValue": 3.5 } },
        { "key": "ignored_non_key", "value": null }
    ]);
    let evals = evaluations_in_attributes(&otlp_kv);
    assert_eq!(evals.len(), 3);
    assert_eq!(evals[0].flag_key, "checkout _v2");
    assert_eq!(evals[0].provider_name.as_deref(), Some("LaunchDarkly"));

    // Stringified JSON + nested object + feature_flags JSON string map
    let nested_str = json!(
        r#"{"feature_flags":"{\"dark_mode\":true,\"tier\":2}","feature_flag":{"provider_name":{"stringValue":"Split"}}}"#
    );
    let evals2 = evaluations_in_attributes(&nested_str);
    assert_eq!(evals2.len(), 2);

    // Invalid JSON string returns empty
    assert!(evaluations_in_attributes(&json!("not-json")).is_empty());

    // Span events as JSON string and mixed stringified event items + provider inheritance from span
    let span_attrs = json!({ "feature_flag.provider_name": "Statsig" });
    let span_events = json!(
        r#"[{"name":"feature_flag.evaluation","attributes":{"feature_flag.key":"f1","feature_flag.variant":"on"}},"{\"name\":\"feature_flag\",\"attributes\":{\"feature_flag.key\":\"f1\",\"feature_flag.variant\":\"on\"}}","bad-event",123]"#
    );
    let from_span = evaluations_in_span(&span_attrs, &span_events);
    assert_eq!(from_span.len(), 1);
    assert_eq!(from_span[0].provider_name.as_deref(), Some("Statsig"));

    // Formatting & percentile edge cases
    assert_eq!(latency_percentile_ms(&[], 0.99), 0.0);
    assert_eq!(latency_percentile_ms(&[10.0, 20.0, 30.0], 0.5), 20.0);
    assert_eq!(format_rate_percent(0.0), "0%");
    assert_eq!(format_rate_percent(0.0025), "0.25%");
    assert_eq!(format_rate_percent(0.123), "12.3%");
    assert_eq!(format_latency_ms(250.4), "250\u{a0}ms");
    assert_eq!(format_latency_ms(1500.0), "1.5\u{a0}s");

    // Insufficient data: <2 observed vs >=2 observed but <2 eligible
    let one_variant = compare_variants(CompareInput {
        flag_key: "   ".to_string(),
        variants: vec![VariantMetrics {
            variant: "only".to_string(),
            span_count: 100,
            ..VariantMetrics::default()
        }],
        provider_name: None,
        service_id: None,
        service_name: None,
        sensitivity_multiplier: 1.0,
    });
    assert_eq!(one_variant.verdict, Verdict::InsufficientData);
    assert_eq!(one_variant.flag_key, "unknown-flag");

    let two_small = compare_variants(CompareInput {
        flag_key: "f".to_string(),
        variants: vec![
            VariantMetrics {
                variant: "a".to_string(),
                span_count: 1,
                ..Default::default()
            },
            VariantMetrics {
                variant: "b".to_string(),
                span_count: 1,
                ..Default::default()
            },
        ],
        provider_name: None,
        service_id: None,
        service_name: None,
        sensitivity_multiplier: 1.0,
    });
    assert_eq!(two_small.verdict, Verdict::InsufficientData);

    // Non-control baseline selection + all 4 regression signals (error_rate, p99_latency >=10x,
    // exception_rate, rum_error_rate) with zero-baseline & non-zero baseline + sensitivity > 1.
    let reg = compare_variants(CompareInput {
        flag_key: "new-checkout".to_string(),
        variants: vec![
            VariantMetrics {
                variant: "variant-a".to_string(),
                span_count: 500,
                error_span_count: 5,
                p99_latency_ms: 50.0,
                exception_count: 0,
                rum_session_count: Some(200),
                rum_error_session_count: Some(2),
                provider_name: Some("LaunchDarkly".to_string()),
                ..Default::default()
            },
            VariantMetrics {
                variant: "variant-b".to_string(),
                span_count: 400,
                error_span_count: 120,
                p99_latency_ms: 900.0,
                exception_count: 80,
                rum_session_count: Some(200),
                rum_error_session_count: Some(60),
                ..Default::default()
            },
        ],
        provider_name: None,
        service_id: None,
        service_name: None,
        sensitivity_multiplier: 1.5,
    });
    assert_eq!(reg.verdict, Verdict::Regression);
    assert_eq!(reg.regressions.len(), 1);
    assert_eq!(reg.regressions[0].signals.len(), 4);

    // RUM-only cohort comparison (span_count < MIN_SPANS_PER_VARIANT, rum_session_count >= MIN)
    let rum_only = compare_variants(CompareInput {
        flag_key: "ui-banner".to_string(),
        variants: vec![
            VariantMetrics {
                variant: "alpha".to_string(),
                span_count: 0,
                rum_session_count: Some(150),
                rum_error_session_count: Some(0),
                ..Default::default()
            },
            VariantMetrics {
                variant: "beta".to_string(),
                span_count: 0,
                rum_session_count: Some(150),
                rum_error_session_count: Some(40),
                ..Default::default()
            },
        ],
        provider_name: None,
        service_id: None,
        service_name: None,
        sensitivity_multiplier: 1.0,
    });
    assert_eq!(rum_only.verdict, Verdict::Regression);

    // Healthy verdict
    let healthy = compare_variants(CompareInput {
        flag_key: "steady".to_string(),
        variants: vec![
            VariantMetrics {
                variant: "control".to_string(),
                span_count: 200,
                error_span_count: 2,
                p99_latency_ms: 100.0,
                ..Default::default()
            },
            VariantMetrics {
                variant: "treatment".to_string(),
                span_count: 200,
                error_span_count: 2,
                p99_latency_ms: 105.0,
                ..Default::default()
            },
        ],
        provider_name: None,
        service_id: None,
        service_name: None,
        sensitivity_multiplier: 1.0,
    });
    assert_eq!(healthy.verdict, Verdict::Healthy);
}

#[test]
fn select_baseline_and_multiple_regressions_exercise_all_tiebreakers() {
    let vm = |variant: &str, span_count: u64, error_span_count: u64, p99: f64| VariantMetrics {
        variant: variant.to_string(),
        span_count,
        error_span_count,
        exception_count: 0,
        p99_latency_ms: p99,
        rum_session_count: Some(0),
        rum_error_session_count: Some(0),
        provider_name: None,
        sample_trace_id: None,
    };

    // Control variant tiebreakers (same priority or different priorities/span_count/name)
    let controls = vec![vm("off", 100, 1, 10.0), vm("control", 200, 2, 12.0)];
    let picked = super::select_baseline(&controls);
    assert_eq!(picked.map(|v| v.variant.as_str()), Some("off"));

    // Non-control healthy variants with tied volume -> tiebreak on error_rate, p99, then variant name
    let non_controls = vec![
        vm("v_z", 100, 1, 50.0),
        vm("v_a", 100, 1, 50.0),
        vm("v_slower", 100, 1, 90.0),
        vm("v_err", 100, 2, 10.0),
    ];
    let picked_non_ctrl = super::select_baseline(&non_controls);
    assert_eq!(picked_non_ctrl.map(|v| v.variant.as_str()), Some("v_a"));

    // Multiple regressed variants sorted by severity_score then suspect_variant
    let multi = compare_variants(CompareInput {
        flag_key: "multi_reg".to_string(),
        provider_name: None,
        service_id: None,
        service_name: None,
        sensitivity_multiplier: 1.0,
        variants: vec![
            vm("control", 200, 2, 20.0),
            vm("bad_z", 200, 80, 20.0),
            vm("bad_a", 200, 80, 20.0),
        ],
    });
    assert_eq!(multi.verdict, Verdict::Regression);
    assert_eq!(multi.regressions.len(), 2);
    assert_eq!(multi.regressions[0].suspect_variant, "bad_a");
    assert_eq!(multi.regressions[1].suspect_variant, "bad_z");
}
