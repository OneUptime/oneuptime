use super::finalize::{finalize_sample, leave_out, order_for_model, recognize_samples};
use super::sampling::{SourceRead, StoreSample};
use super::statements::*;
use super::*;
use crate::data_security::content_scan::model_files::test_helpers::{
    synthetic_test_model_context, synthetic_test_scan_setup,
};
use crate::data_security::content_scan::sampler::ContentScanResult;
use crate::data_security::content_scan::setup::ScanSetup;
use chrono::Duration;
use serde_json::json;
use std::collections::HashMap;

mod left_out;
mod results;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// What a scan of the last hour says of the store that `sample` was taken of.
async fn finished(sample: StoreSample, setup: &ScanSetup) -> ContentScanResult {
    let until = Utc::now();
    let window = TelemetryReadWindow {
        project_id: Uuid::nil(),
        since: until - Duration::hours(1),
        until,
    };
    let samples = [sample];
    let recognized = recognize_samples(&samples, setup, until).await.pop();
    let [sample] = samples;
    finalize_sample(sample, None, window, setup, recognized.flatten(), &[])
}

#[test]
fn attribute_keys_fold_numeric_segments_into_brackets() {
    assert_eq!(
        fold_attribute_key("gen_ai.prompt.3.content"),
        "gen_ai.prompt[].content"
    );
    assert_eq!(
        fold_attribute_key("llm.input_messages.0.message.content"),
        "llm.input_messages[].message.content"
    );
    assert_eq!(
        fold_attribute_key("http.request.header.cookie"),
        "http.request.header.cookie"
    );
}

#[test]
fn conversation_content_keys_match_prompt_completion_and_indexed_conventions() {
    assert!(is_conversation_content_key("gen_ai.input.messages"));
    assert!(is_conversation_content_key("gen_ai.prompt.0.content"));
    assert!(!is_conversation_content_key("gen_ai.prompt.0.role"));
    assert!(is_conversation_content_key(
        "llm.output_messages.2.message.content"
    ));
    assert!(!is_conversation_content_key(
        "llm.output_messages.2.message.role"
    ));
    assert!(!is_conversation_content_key("http.method"));
}

#[test]
fn exclusions_match_full_paths_prefixes_and_bare_attribute_keys() {
    let excl = vec!["http.url".to_string(), "attributes.debug".to_string()];
    assert!(is_excluded_location("attributes.http.url", &excl));
    assert!(is_excluded_location(
        "spans.attributes.http.url.query",
        &excl
    ));
    assert!(is_excluded_location("attributes.debug.trace", &excl));
    assert!(!is_excluded_location("attributes.user.email", &excl));
}

#[test]
fn raw_json_value_recovers_truncated_strings() {
    assert_eq!(from_raw_json_value(r#""hello\nworld""#), "hello\nworld");
    assert_eq!(
        from_raw_json_value(r#""cut mid escape\u00"#),
        "cut mid escape"
    );
    assert_eq!(from_raw_json_value("null"), "");
    assert_eq!(from_raw_json_value("42"), "42");
}

#[test]
fn metric_rotation_plan_advances_cursor_round_the_ring() {
    let until = Utc::now();
    let metrics: Vec<MetricToRead> = (0..25)
        .map(|i| MetricToRead {
            owner_id: "00000000-0000-4000-8000-000000000001".to_string(),
            metric_name: format!("app.metric.{i:02}"),
            points: (i + 1) as u64,
            newest_minute: until,
            newest_minute_points: 5,
            first_minute: None,
        })
        .collect();
    let first = plan_metrics_to_read(&metrics, 10, 10, 0, None, &HashMap::new());
    assert_eq!(first.metrics.len(), 10);
    let cursor1 = first
        .cursors
        .get("00000000-0000-4000-8000-000000000001")
        .copied();
    assert!(cursor1.is_some());

    let second = plan_metrics_to_read(&metrics, 10, 10, 1, None, &first.cursors);
    assert_eq!(second.metrics.len(), 10);
    let cursor2 = second
        .cursors
        .get("00000000-0000-4000-8000-000000000001")
        .copied();
    assert_ne!(cursor1, cursor2);
}

#[test]
fn metric_reads_by_owner_redistributes_unused_slots_fairly() {
    let mut counts = HashMap::new();
    counts.insert("svc-a".to_string(), 3);
    counts.insert("svc-b".to_string(), 50);
    let alloc = metric_reads_by_owner(&counts, 10, 20, 0);
    assert_eq!(alloc.get("svc-a"), Some(&3));
    assert_eq!(alloc.get("svc-b"), Some(&17));
}

#[test]
fn telemetry_statements_use_exact_clickhouse_tables_and_conditions() {
    let now = Utc::now();
    let window = TelemetryReadWindow {
        project_id: Uuid::nil(),
        since: now - Duration::hours(1),
        until: now,
    };
    let logs =
        build_telemetry_owners_statement(window, TelemetrySampleSource::Logs, &[], 200, Some(500));
    assert!(logs.sql.contains("FROM LogItemV3"));
    assert!(logs
        .sql
        .contains("assumeNotNull(primaryEntityType) IN ('', 'OpenTelemetry')"));

    let ex = build_telemetry_owners_statement(
        window,
        TelemetrySampleSource::Exceptions,
        &[],
        200,
        Some(500),
    );
    assert!(ex.sql.contains("FROM ExceptionItemV3"));

    let rum = build_telemetry_owners_statement(
        window,
        TelemetrySampleSource::RumSessions,
        &[],
        200,
        None,
    );
    assert!(rum.sql.contains("FROM RumSessionV1"));
    assert!(rum.sql.contains("uniq(sessionId)"));

    let metrics = build_telemetry_metrics_statement(
        window,
        &["00000000-0000-4000-8000-000000000001".to_string()],
        1000,
        20000,
        true,
    );
    assert!(metrics.sql.contains("FROM MetricItemAggMV1m"));
}

#[tokio::test]
async fn finalize_sample_runs_synthetic_onnx_model_on_log_body_only() -> TestResult {
    let model = synthetic_test_model_context(60_000.0, 60_000.0)?;
    let setup = synthetic_test_scan_setup(Some(model));
    let mut sample = StoreSample::new(
        "00000000-0000-4000-8000-000000000001".to_string(),
        kind::TELEMETRY_LOGS,
        false,
        500,
        false,
    );
    let mut bytes_left = 1_000_000u64;
    let body_text = "Ticket for Maria Gonzalez at 14 Calle Mayor, order delivered";
    sample.add_value(
        "body",
        DataStoreLocationKind::Body,
        body_text,
        &mut bytes_left,
        None,
    );
    sample.add_value(
        "attributes.custom_short_tag",
        DataStoreLocationKind::Attribute,
        "Maria Gonzalez",
        &mut bytes_left,
        None,
    );

    let result = finished(sample, &setup).await;
    assert!(
        result.warnings.is_empty(),
        "warnings: {:?}",
        result.warnings
    );

    let body_loc = result
        .locations
        .iter()
        .find(|l| l.location == "body")
        .ok_or("expected body finding")?;
    assert!(body_loc
        .classifications
        .iter()
        .any(|c| c.found.data_type_id == "person-name" && c.found_by_model));
    assert!(body_loc
        .classifications
        .iter()
        .any(|c| c.found.data_type_id == "postal-address" && c.found_by_model));

    // Short non-free-text attribute must NOT be sent to the model (read_with_model == false).
    assert!(!result
        .locations
        .iter()
        .any(|l| l.location == "attributes.custom_short_tag"));

    // Model-made findings never emit fingerprints.
    assert!(!result.fingerprints.contains_key("person-name"));
    assert!(!result.fingerprints.contains_key("postal-address"));
    Ok(())
}

#[test]
fn read_count_parses_integers_floats_strings_and_rejects_invalid_values() {
    assert_eq!(read_count(None), 0);
    assert_eq!(read_count(Some(&json!(null))), 0);
    assert_eq!(read_count(Some(&json!(true))), 0);
    assert_eq!(read_count(Some(&json!(42u64))), 42);
    assert_eq!(read_count(Some(&json!(-5))), 0);
    assert_eq!(read_count(Some(&json!(12.9))), 12);
    assert_eq!(read_count(Some(&json!(-12.9))), 0);
    assert_eq!(read_count(Some(&json!(" 99 "))), 99);
    assert_eq!(read_count(Some(&json!(" 17.8 "))), 17);
    assert_eq!(read_count(Some(&json!("-3.5"))), 0);
    assert_eq!(read_count(Some(&json!("NaN"))), 0);
    assert_eq!(read_count(Some(&json!("not-a-number"))), 0);
}
