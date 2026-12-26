use std::collections::{HashMap, HashSet};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde_json::json;
use uuid::Uuid;

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct StubLogReads {
    restricted: HashSet<String>,
    log_health: Vec<ServiceLogHealth>,
    span_health: Result<Vec<ServiceSpanHealth>, String>,
    names: HashMap<String, String>,
    error_patterns: Vec<TopErrorPattern>,
    code_locations: Vec<ErrorPatternCodeLocation>,
    failing_ops: Vec<OperationRow>,
    failed_spans: Vec<SpanRow>,
    log_counts: HashMap<String, f64>,
    noisy_patterns: ServiceLogPatterns,
}

#[async_trait]
impl LogReads for StubLogReads {
    async fn restricted_service_ids(&self, _project_id: Uuid) -> Result<HashSet<String>, String> {
        Ok(self.restricted.clone())
    }
    async fn service_log_health(
        &self,
        _project_id: Uuid,
        _window: LogInsightWindow,
    ) -> Result<Vec<ServiceLogHealth>, String> {
        Ok(self.log_health.clone())
    }
    async fn service_span_health(
        &self,
        _project_id: Uuid,
        _window: LogInsightWindow,
    ) -> Result<Vec<ServiceSpanHealth>, String> {
        self.span_health.clone()
    }
    async fn service_names(
        &self,
        _project_id: Uuid,
        _service_ids: &[String],
    ) -> Result<HashMap<String, String>, String> {
        Ok(self.names.clone())
    }
    async fn top_error_patterns(
        &self,
        _project_id: Uuid,
        _service_id: &str,
        _window: LogInsightWindow,
        _limit: u32,
    ) -> Result<Vec<TopErrorPattern>, String> {
        Ok(self.error_patterns.clone())
    }
    async fn error_pattern_code_locations(
        &self,
        _project_id: Uuid,
        _service_id: &str,
        _window: LogInsightWindow,
        _pattern: &str,
    ) -> Result<Vec<ErrorPatternCodeLocation>, String> {
        Ok(self.code_locations.clone())
    }
    async fn failing_operations(
        &self,
        _project_id: Uuid,
        _service_id: &str,
        _window: LogInsightWindow,
    ) -> Result<Vec<OperationRow>, String> {
        Ok(self.failing_ops.clone())
    }
    async fn failed_spans(
        &self,
        _project_id: Uuid,
        _service_id: &str,
        _operation: &str,
        _start: DateTime<Utc>,
        _before: DateTime<Utc>,
    ) -> Result<Vec<SpanRow>, String> {
        Ok(self.failed_spans.clone())
    }
    async fn log_counts_by_trace(
        &self,
        _project_id: Uuid,
        _service_id: &str,
        _window: LogInsightWindow,
        _trace_ids: &[String],
    ) -> Result<HashMap<String, f64>, String> {
        Ok(self.log_counts.clone())
    }
    async fn service_log_patterns(
        &self,
        _project_id: Uuid,
        _service_id: &str,
        _window: LogInsightWindow,
    ) -> Result<ServiceLogPatterns, String> {
        Ok(self.noisy_patterns.clone())
    }
}

#[test]
fn code_location_of_and_to_service_readings_handle_present_and_missing_fields() {
    assert!(code_location_of(&json!({})).is_none());
    let loc = code_location_of(&json!({
        "filePath": "src/checkout.rs",
        "functionName": "charge",
        "lineNumber": 42.0
    }));
    assert_eq!(
        loc,
        Some(LogCodeLocation {
            file_path: "src/checkout.rs".to_string(),
            function_name: Some("charge".to_string()),
            line_number: Some(42),
        })
    );
    let loc_empty_fn = code_location_of(&json!({
        "filePath": "src/a.rs",
        "functionName": "",
    }));
    assert_eq!(
        loc_empty_fn.as_ref().and_then(|l| l.function_name.as_ref()),
        None
    );

    let readings = to_service_readings(
        &[
            ServiceLogHealth {
                primary_entity_id: "  SVC-1 ".to_string(),
                log_count: 100.0,
                error_log_count: 20.0,
                traced_log_count: 50.0,
            },
            ServiceLogHealth {
                primary_entity_id: "   ".to_string(),
                log_count: 10.0,
                error_log_count: 0.0,
                traced_log_count: 0.0,
            },
        ],
        &[ServiceSpanHealth {
            primary_entity_id: "svc-1".to_string(),
            span_count: 500.0,
            failed_span_count: 25.0,
            root_span_count: 200.0,
        }],
    );
    assert_eq!(readings.len(), 1);
    assert_eq!(readings[0].service_id, "svc-1");
    assert_eq!(readings[0].span_count, 500.0);
}

#[tokio::test]
async fn look_at_logs_covers_error_silent_no_trace_noisy_and_span_fallback() -> TestResult {
    let project_id = Uuid::new_v4();
    let svc_id = Uuid::new_v4().to_string();
    let svc_empty_name = Uuid::new_v4().to_string();
    let svc_restricted = Uuid::new_v4().to_string();
    let now = Utc::now();
    let span_start_ns = (now - ChronoDuration::minutes(20))
        .timestamp_nanos_opt()
        .unwrap_or(0) as f64;

    let mut failed_spans = Vec::new();
    for i in 0..10 {
        let mut attrs = HashMap::new();
        attrs.insert("code.filepath".to_string(), "src/orders.rs".to_string());
        attrs.insert("code.function".to_string(), "create_order".to_string());
        attrs.insert("code.lineno".to_string(), "88".to_string());
        failed_spans.push(SpanRow {
            trace_id: format!("trace-{i:04}"),
            span_id: format!("span-{i:04}"),
            parent_span_id: None,
            name: "POST /orders".to_string(),
            kind: Some("SPAN_KIND_SERVER".to_string()),
            primary_entity_id: svc_id.clone(),
            start_time_unix_nano: span_start_ns,
            end_time_unix_nano: span_start_ns + 5_000_000.0,
            duration_unix_nano: 5_000_000.0,
            status_message: Some("timeout talking to db".to_string()),
            has_exception: false,
            events: Vec::new(),
            attributes: attrs,
        });
    }

    let reads = StubLogReads {
        restricted: HashSet::from([svc_restricted.clone()]),
        log_health: vec![
            ServiceLogHealth {
                primary_entity_id: svc_id.clone(),
                log_count: 150_000.0,
                error_log_count: 5_000.0,
                traced_log_count: 0.0,
            },
            ServiceLogHealth {
                primary_entity_id: svc_empty_name.clone(),
                log_count: 20_000.0,
                error_log_count: 1_200.0,
                traced_log_count: 0.0,
            },
            ServiceLogHealth {
                primary_entity_id: svc_restricted,
                log_count: 200_000.0,
                error_log_count: 9_000.0,
                traced_log_count: 0.0,
            },
        ],
        span_health: Ok(vec![
            ServiceSpanHealth {
                primary_entity_id: svc_id.clone(),
                span_count: 5_000.0,
                failed_span_count: 200.0,
                root_span_count: 1_000.0,
            },
            ServiceSpanHealth {
                primary_entity_id: svc_empty_name.clone(),
                span_count: 2_000.0,
                failed_span_count: 100.0,
                root_span_count: 500.0,
            },
        ]),
        names: HashMap::from([
            (svc_id.clone(), "orders-api".to_string()),
            (svc_empty_name.clone(), String::new()),
        ]),
        error_patterns: vec![TopErrorPattern {
            pattern: "Database connection pool exhausted for tenant <uuid>".to_string(),
            sample_body: "Database connection pool exhausted for tenant abc".to_string(),
            count: 4_000.0,
            severities: vec!["Error".to_string()],
            trace_count: 50.0,
            sample_trace_ids: vec!["t1".to_string()],
        }],
        code_locations: vec![ErrorPatternCodeLocation {
            file_path: "src/db/pool.rs".to_string(),
            function_name: "acquire".to_string(),
            line_number: "123".to_string(),
        }],
        failing_ops: vec![OperationRow {
            name: "POST /orders".to_string(),
            count: 1_000.0,
            error_count: 150.0,
            p50_ms: 40.0,
            p99_ms: 250.0,
        }],
        failed_spans,
        log_counts: HashMap::new(),
        noisy_patterns: ServiceLogPatterns {
            sampled_log_count: 10_000.0,
            patterns: vec![TopErrorPattern {
                pattern: "Heartbeat health check ok for worker <num>".to_string(),
                sample_body: "Heartbeat health check ok for worker 7".to_string(),
                count: 8_500.0,
                severities: vec!["Information".to_string()],
                trace_count: 0.0,
                sample_trace_ids: Vec::new(),
            }],
        },
    };

    // The services of a project no look came to before.
    let turns = || Turns::new(TelemetryAiLane::Log);
    let candidates = look_at_logs(&reads, &mut turns(), project_id, now).await?;
    assert!(
        candidates.len() >= 4,
        "expected error + silent + no-trace + noisy candidates, got {}",
        candidates.len()
    );

    // Span health read failure still returns log-only candidates (error + noisy).
    let fallback_reads = StubLogReads {
        span_health: Err("clickhouse timeout".to_string()),
        ..reads
    };
    let fallback = look_at_logs(&fallback_reads, &mut turns(), project_id, now).await?;
    assert!(!fallback.is_empty());

    // Empty services -> empty candidates.
    let empty_reads = StubLogReads {
        log_health: Vec::new(),
        ..fallback_reads
    };
    assert!(look_at_logs(&empty_reads, &mut turns(), project_id, now)
        .await?
        .is_empty());

    Ok(())
}

/// Ten services and three hosts that log more errors than any of them: every service has its
/// finding once its turn came, and the hosts take none.
#[tokio::test]
async fn every_service_with_error_logs_has_its_finding_after_its_turn() -> TestResult {
    let ids = |from: u128, count: u128| -> Vec<Uuid> {
        (from..from + count).map(Uuid::from_u128).collect()
    };
    let (services, hosts) = (ids(1, 10), ids(100, 3));
    let mut error_log_count = 1_000.0;
    let mut log_health = Vec::new();
    for id in services.iter().chain(&hosts) {
        error_log_count += 100.0;
        log_health.push(ServiceLogHealth {
            primary_entity_id: id.to_string(),
            log_count: 5_000.0,
            error_log_count,
            traced_log_count: 5_000.0,
        });
    }
    let reads = StubLogReads {
        restricted: HashSet::new(),
        log_health,
        span_health: Ok(Vec::new()),
        names: services
            .iter()
            .map(|id| (id.to_string(), "a service".to_string()))
            .collect(),
        error_patterns: vec![TopErrorPattern {
            pattern: "Database connection pool exhausted for tenant <uuid>".to_string(),
            sample_body: "Database connection pool exhausted for tenant abc".to_string(),
            count: 900.0,
            severities: vec!["Error".to_string()],
            trace_count: 50.0,
            sample_trace_ids: Vec::new(),
        }],
        code_locations: Vec::new(),
        failing_ops: Vec::new(),
        failed_spans: Vec::new(),
        log_counts: HashMap::new(),
        noisy_patterns: ServiceLogPatterns::default(),
    };

    let mut turns = Turns::new(TelemetryAiLane::Log);
    let mut found_in = HashSet::new();
    let mut found_after_each = Vec::new();
    for hour in 0..4 {
        let now = Utc::now() + ChronoDuration::hours(hour);
        let found = look_at_logs(&reads, &mut turns, Uuid::from_u128(500), now).await?;
        found_in.extend(found.iter().filter_map(|found| found.telemetry_service_id));
        found_after_each.push(found_in.len());
    }
    assert_eq!(found_after_each, [3, 6, 9, 10]);
    assert_eq!(found_in, HashSet::from_iter(services));
    Ok(())
}
