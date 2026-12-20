use super::statements::*;
use super::*;
use chrono::Duration;
use std::collections::HashMap;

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
