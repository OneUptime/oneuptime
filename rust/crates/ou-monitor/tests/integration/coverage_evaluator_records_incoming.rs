//! Comprehensive behavioral & coverage tests for `ou-monitor` Batch M4:
//! - `active_hours.rs`, `schedule.rs`, `evidence_redaction.rs`, `js_expression.rs`,
//!   `grouping.rs`, `heartbeat_state.rs`, `probe_agreement.rs`, `monitor_log.rs`,
//!   `evaluation_summary.rs`, `records/store.rs`, `incoming_jobs.rs`, `monitor_keys.rs`

use chrono::{Duration as ChronoDuration, TimeZone, Utc};
use ou_base_api::InMemoryAuthResolver;
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_ch::testing::{fresh_clickhouse, TestingError};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig, ClickHouseError};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::{
    CoreDomainConfig, CoreDomainState, InMemoryCoreStore, MonitorRecord, MonitorStore,
};
use ou_monitor::active_hours::{has_active_hours, is_criteria_active};
use ou_monitor::criteria::{MetCriteria, StepVerdict};
use ou_monitor::criteria_types::monitor_type;
use ou_monitor::evaluation_summary::{
    MonitorEvaluationCriteriaResult, MonitorEvaluationEvent, MonitorEvaluationSummary,
    OnCallPageTiming, SkippedIncomingRequestsNote,
};
use ou_monitor::evaluator::{CoreStatusWriter, PgMonitorEvaluator};
use ou_monitor::evidence_redaction::{
    hide_secret_values, redact_for_persistence, strip_agent_credentials, to_stored_check,
};
use ou_monitor::grouping::{
    collect_recoveries, decide_for_matched_criteria, is_grouping_configured, normalize_json_path,
    request_body_object, steps_configure_grouping, GroupingDecision,
};
use ou_monitor::heartbeat_state::{
    HeartbeatArrivalKind, HeartbeatEvaluation, HeartbeatKind, HeartbeatWrite, MonitorHeartbeatState,
};
use ou_monitor::incoming_jobs::MonitorSweepEvaluationJob;
use ou_monitor::js_expression::{
    build_expression_storage_map, describe_met_expression, evaluate_javascript_expression,
    extract_expression_references,
};
use ou_monitor::monitor_keys::{KeySecrets, MonitorKeys, PauseReason};
use ou_monitor::monitor_log::{
    compute_probe_state_fingerprint, last_log_persist_fence_key, last_log_persist_interval,
    persist_incoming_email_request, persist_probe_last_monitoring_log,
    persist_server_monitor_response_with_options, read_monitor_log_retention_days,
    redact_check_for_log, ClickHouseMonitorLogWriter, MonitorLogRecord, MonitorLogWriter,
    ProbeLastLogWriteFence,
};
use ou_monitor::probe_agreement::{
    can_reuse_compact_verdict, check_probe_agreement, criteria_hash_of_step,
    probe_verdict_cache_key, required_probe_agreement_count, AssignedProbeRow,
    CacheProbeVerdictStore, CompactProbeVerdict, InMemoryProbeVerdictStore, ProbeAgreementInput,
    ProbeVerdictStore,
};
use ou_monitor::record_text::Json;
use ou_monitor::records::{EmailReplyNote, MonitorRecords, RecordKind};
use ou_monitor::schedule::{
    interval_in_ms, next_execution, normalize_interval, resolve_next_ping_at,
};
use ou_monitor::telemetry_monitor::ProbeStatusMonitorEvaluator;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::error::Error;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

fn obj(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

// ============================================================================
// 1. Pure & local async helpers: active_hours, schedule, evidence_redaction,
//    js_expression, grouping, heartbeat_state, probe_agreement, evaluation_summary
// ============================================================================

#[tokio::test]
async fn active_hours_schedule_redaction_js_grouping_heartbeat_and_agreement() -> TestResult {
    let monday_noon = Utc
        .with_ymd_and_hms(2026, 6, 15, 12, 0, 0)
        .single()
        .ok_or("ts")?;
    let monday_23 = Utc
        .with_ymd_and_hms(2026, 6, 15, 23, 0, 0)
        .single()
        .ok_or("ts")?;

    // --- active_hours ---
    assert!(!has_active_hours(&Map::new()));
    assert!(!has_active_hours(&obj(
        json!({ "activeHours": { "restrictionType": "None" } })
    )));
    assert!(is_criteria_active(&Map::new(), monday_noon));

    // Unknown timezone -> fail open (true)
    assert!(is_criteria_active(
        &obj(json!({
            "activeHoursTimezone": "Mars/Olympus",
            "activeHours": { "restrictionType": "Daily", "dayRestrictionTimes": { "startTime": "09:00", "endTime": "17:00" } }
        })),
        monday_23
    ));
    // Daily overnight window wrapped in RestrictionTimes + DateTime envelope
    let daily_overnight = obj(json!({
        "activeHoursTimezone": "UTC",
        "activeHours": {
            "_type": "RestrictionTimes",
            "value": {
                "restictionType": "Daily",
                "dayRestrictionTimes": {
                    "startTime": { "_type": "DateTime", "value": "2026-06-15T22:00:00Z" },
                    "endTime": "06:00"
                }
            }
        }
    }));
    assert!(has_active_hours(&daily_overnight));
    assert!(is_criteria_active(&daily_overnight, monday_23));
    assert!(!is_criteria_active(&daily_overnight, monday_noon));

    // Weekly wraparound + weekday from moment
    let weekly_wrap = obj(json!({
        "activeHours": {
            "weeklyRestrictionTimes": [{
                "startTime": "2026-06-19T22:00:00Z", // Friday 22:00
                "endTime": "2026-06-15T06:00:00Z"    // Monday 06:00 (wraps over week boundary)
            }]
        }
    }));
    assert!(has_active_hours(&weekly_wrap));
    assert!(!is_criteria_active(&weekly_wrap, monday_noon));

    // Simple { days, from, to } with numeric & named days (Mon..Sun)
    let simple = obj(json!({
        "activeHours": {
            "days": ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday", 0],
            "from": "08:00",
            "to": "18:00"
        }
    }));
    assert!(is_criteria_active(&simple, monday_noon));
    assert!(!is_criteria_active(&simple, monday_23));
    // Equal start/end -> empty windows -> fail open
    let empty_win = obj(json!({
        "activeHours": { "restrictionType": "Daily", "dayRestrictionTimes": { "startTime": "09:00", "endTime": "09:00" } }
    }));
    assert!(is_criteria_active(&empty_win, monday_noon));

    // --- schedule.rs (extended crons: L, L-3, FRIL, 7L, bare L, ?, month/dow names, ranges/steps) ---
    assert!(next_execution("", monday_noon).is_none());
    for expr in [
        "0 0 L * *",
        "0 0 L-3 * *",
        "0 9 * * FRIL",
        "0 9 * * 7L",
        "0 9 * * L",
        "0 0 ? JAN-DEC MON-FRI",
        "*/15 1-5/2 15 * *",
        "0 0 1 DEC *",
    ] {
        assert!(
            next_execution(expr, monday_noon).is_some(),
            "cron failed: {expr}"
        );
    }
    for bad in [
        "0 0 L-40 * *",
        "0 9 * * 9L",
        "*/0 * * * *",
        "0 0 5-2 * *",
        "0 0 99 * *",
        "bad",
    ] {
        assert!(
            next_execution(bad, monday_noon).is_none(),
            "bad cron should fail: {bad}"
        );
    }
    assert!(interval_in_ms("*/5 * * * *", monday_noon).is_some());
    assert!(normalize_interval("Every 5 minutes").is_some());
    let _ = resolve_next_ping_at(
        Some("*/5 * * * *"),
        monday_noon,
        monday_noon + ChronoDuration::minutes(1),
    );

    // --- evidence_redaction ---
    let secret_payload = json!({
        "msg": "token=supersecret1234 and supersecret",
        "arr": ["abc", "supersecret1234"],
        "nested": { "k": "prefix-supersecret-suffix", "n": 42, "b": true }
    });
    let hidden = hide_secret_values(
        &secret_payload,
        &[
            "abc".to_string(),
            "supersecret".to_string(),
            "supersecret1234".to_string(),
        ],
    );
    assert!(!hidden.to_string().contains("supersecret"));
    assert!(hidden["arr"][0] == json!("abc")); // <4 chars not redacted
    let stored = to_stored_check(
        &json!({ "responseBody": "hello", "authorization": "Bearer xyz", "screenshots": ["img"] }),
        Some("API"),
        Some("https://api.example.com?token={{monitorSecrets.T}}"),
        false,
        false,
    );
    assert!(stored.is_object());
    let _ = redact_for_persistence(&json!({ "password": "p", "_type": "Secret", "value": "v" }));
    let _ = strip_agent_credentials(&json!({ "secretKey": "k", "host": "h1" }));

    // --- js_expression ---
    let check_for_js = json!({
        "responseCode": 200,
        "requestBody": r#"{"items":[1,2,3],"secret":"top-secret"}"#,
        "responseHeaders": { "x-api-key": "k-123" },
        "longField": "x".repeat(200),
        "a": 1, "b": 2, "c": 3, "d": 4, "e": 5, "f": 6
    });
    let smap = build_expression_storage_map("API", &check_for_js);
    assert_eq!(smap["responseStatusCode"].as_f64(), Some(200.0));
    assert_eq!(smap["requestBody"]["items"][1], json!(2));

    let refs = extract_expression_references(
        "{{#each x}} {{a}} {{a}} {{@index}} {{/each}} {{unclosed\n{{b}}",
    );
    assert_eq!(refs, vec!["a", "b"]);

    let storage_json: Json = serde_json::from_value(smap.clone())?;
    let desc_no_vals = describe_met_expression("{{a}} == 1", &storage_json, false);
    assert!(!desc_no_vals.contains("Values:"));
    let desc_rich = describe_met_expression(
        "{{missingPath}} || {{requestBody.secret}} || {{longField}} || {{a}} || {{b}} || {{c}}",
        &storage_json,
        true,
    );
    assert!(desc_rich.contains("was not found"));
    assert!(desc_rich.contains("[REDACTED]"));
    assert!(desc_rich.contains('…'));

    let js_ok = evaluate_javascript_expression(
        "API",
        &check_for_js,
        "{{responseStatusCode}} === 200 // trailing comment",
        true,
    )
    .await;
    assert!(js_ok.is_some());
    assert!(evaluate_javascript_expression(
        "API",
        &check_for_js,
        "{{responseStatusCode}} === 500",
        false
    )
    .await
    .is_none());

    // --- grouping ---
    assert!(normalize_json_path("").is_none());
    assert!(normalize_json_path("requestBody").is_none());
    assert!(normalize_json_path("requestHeaders.x").is_none());
    assert!(normalize_json_path("incomingRequest.x").is_none());
    assert_eq!(
        normalize_json_path("requestBody[*].id").as_deref(),
        Some("[*].id")
    );
    assert_eq!(
        normalize_json_path("$.requestBody.alerts[*].name").as_deref(),
        Some("alerts[*].name")
    );
    assert!(request_body_object(&json!({ "requestBody": r#"{"a":1}"# })).is_some());
    assert!(request_body_object(&json!({ "requestBody": 42 })).is_none());

    let grp_crit = obj(json!({
        "id": "c-grp",
        "incidentGrouping": {
            "groupByJSONPath": "alerts[*].name",
            "recoveryPath": "alerts[*].status",
            "recoveryValue": "resolved",
            "recoveryFilterType": "Equal To",
            "maxKeysPerPayload": 10
        }
    }));
    let grp_root_crit = obj(json!({
        "id": "c-grp-root",
        "incidentGrouping": {
            "groupByJSONPath": "alerts[*].name",
            "recoveryPath": "status",
            "recoveryValue": "resolved",
            "recoveryFilterType": "Equal To"
        }
    }));
    assert!(is_grouping_configured(&grp_crit));
    assert!(steps_configure_grouping(&json!({
        "value": { "monitorStepsInstanceArray": [{ "value": { "monitorCriteria": { "value": { "monitorCriteriaInstanceArray": [{ "value": grp_crit }] } } } }] }
    })));
    // Silence-only matched vs unmatched
    assert!(matches!(
        decide_for_matched_criteria(
            &json!({ "onlyCheckForIncomingRequestReceivedAt": true }),
            &grp_crit,
            true
        ),
        GroupingDecision::WholeMonitor {
            root_cause_note: Some(_)
        }
    ));
    assert!(matches!(
        decide_for_matched_criteria(
            &json!({ "onlyCheckForIncomingRequestReceivedAt": true }),
            &grp_crit,
            false
        ),
        GroupingDecision::NoNew
    ));
    // Firing + recovered array items
    let mixed_req = json!({
        "requestBody": {
            "alerts": [
                { "name": "disk-full", "status": "firing" },
                { "name": "cpu-hot", "status": "resolved" },
                { "status": "firing" }
            ]
        }
    });
    assert!(matches!(
        decide_for_matched_criteria(&mixed_req, &grp_crit, false),
        GroupingDecision::PerKeys(ref v) if v.len() == 1
    ));
    let all_rec_req =
        json!({ "requestBody": { "alerts": [{ "name": "cpu-hot", "status": "resolved" }] } });
    assert!(matches!(
        decide_for_matched_criteria(&all_rec_req, &grp_crit, false),
        GroupingDecision::NoNew
    ));
    let empty_arr_req = json!({ "requestBody": { "alerts": [] } });
    assert!(matches!(
        decide_for_matched_criteria(&empty_arr_req, &grp_crit, false),
        GroupingDecision::WholeMonitor {
            root_cause_note: Some(_)
        }
    ));
    let recs = collect_recoveries(&mixed_req, &[&grp_crit], Some("c-grp"));
    assert_eq!(recs.fingerprints.len(), 1);
    let whole_rec = collect_recoveries(
        &json!({ "requestBody": { "status": "resolved", "alerts": [] } }),
        &[&grp_root_crit],
        Some("c-grp-root"),
    );
    assert_eq!(whole_rec.whole_monitor_criteria_ids, vec!["c-grp-root"]);
    // Exercise all recoveryFilterType branches
    for ft in [
        "Is Empty",
        "Is Not Empty",
        "Not Equal To",
        "Contains",
        "Not Contains",
        "Truthy",
    ] {
        let c = obj(json!({
            "id": "c-ft",
            "incidentGrouping": {
                "groupByJSONPath": "svc['name']",
                "recoveryPath": "status",
                "recoveryValue": "ok",
                "recoveryFilterType": ft
            }
        }));
        let _ = decide_for_matched_criteria(
            &json!({ "requestBody": { "svc": { "name": "api" }, "status": "ok" } }),
            &c,
            false,
        );
    }

    // --- heartbeat_state (in-memory & cache-backed) ---
    let m1 = Uuid::new_v4();
    let m2 = Uuid::new_v4();
    let fp_a = MonitorHeartbeatState::fingerprint(&json!({ "ok": true }));
    for hb in [
        MonitorHeartbeatState::default(),
        MonitorHeartbeatState::with_cache(Arc::new(LocalCacheBackend::new(1024))),
    ] {
        let _ = format!("{hb:?}");
        assert!(
            hb.is_write_due(m1, HeartbeatWrite::ServerReport, Some(&fp_a))
                .await
        );
        hb.mark_written(m1, HeartbeatWrite::ServerReport, Some(&fp_a), 60)
            .await;
        assert!(
            !hb.is_write_due(m1, HeartbeatWrite::ServerReport, Some(&fp_a))
                .await
        );
        assert!(
            hb.is_write_due(m1, HeartbeatWrite::ServerReport, Some("other-fp"))
                .await
        );

        let due_batch = hb
            .get_writes_due_batch(&[m1, m2], HeartbeatWrite::ServerReport)
            .await;
        assert!(due_batch.contains(&m2));
        hb.mark_written_batch(&[m2], HeartbeatWrite::IncomingRequest, 60)
            .await;

        hb.record_server_report(m1, monday_noon).await;
        hb.record_incoming_request(m2, monday_noon).await;
        assert!(hb.get_server_report_received_at(m1).await.is_some());
        let arrivals = hb
            .get_latest_arrivals(HeartbeatArrivalKind::IncomingRequest, &[m2])
            .await;
        assert!(arrivals.contains_key(&m2));

        let empty_steps = json!({});
        let eval = HeartbeatEvaluation {
            kind: HeartbeatKind::IncomingRequest,
            monitor_id: m1,
            received_at: Some(monday_noon),
            monitor_steps: &empty_steps,
            monitor_status_id: Some("st-1"),
        };
        hb.mark_evaluated(&eval).await;
        let skip = hb
            .can_skip_evaluation_batch(
                HeartbeatKind::IncomingRequest,
                &[(eval, monday_noon + ChronoDuration::seconds(5))],
            )
            .await;
        let _ = skip;
    }
    let _ = MonitorHeartbeatState::get_shortest_window_in_ms(
        HeartbeatKind::IncomingRequest,
        &json!({}),
    );
    let _ =
        MonitorHeartbeatState::get_shortest_window_in_ms(HeartbeatKind::IncomingEmail, &json!({}));
    let _ = MonitorHeartbeatState::get_incoming_request_fingerprint(
        &json!({ "requestBody": "ok" }),
        &json!({}),
    );
    let _ = MonitorHeartbeatState::get_incoming_request_write_every_seconds(&json!({}));

    // --- probe_agreement (empty, cached fresh, cached stale, has_result=false, fallback judge_step) ---
    let step_map = obj(json!({
        "id": "s1",
        "monitorCriteria": {
            "_type": "MonitorCriteria",
            "value": {
                "monitorCriteriaInstanceArray": [{
                    "_type": "MonitorCriteriaInstance",
                    "value": {
                        "id": "c-down",
                        "name": "Down",
                        "changeMonitorStatus": true,
                        "monitorStatusId": "st-down",
                        "filters": [{ "checkOn": "Is Online", "filterType": "False" }]
                    }
                }]
            }
        }
    }));
    assert!(can_reuse_compact_verdict(&step_map));
    let hash = criteria_hash_of_step(&step_map);
    let _ = probe_verdict_cache_key(&m1.to_string(), "s1", &m2.to_string());
    assert_eq!(required_probe_agreement_count(Some(2), 3), 2);
    assert_eq!(required_probe_agreement_count(None, 3), 3);

    let cur_verdict = StepVerdict {
        first_met: Some(MetCriteria {
            criteria_id: "c-down".to_string(),
            criteria: Map::new(),
            root_cause: "offline".to_string(),
        }),
        status_met: Some(MetCriteria {
            criteria_id: "c-down".to_string(),
            criteria: Map::new(),
            root_cause: "offline".to_string(),
        }),
        ..StepVerdict::default()
    };
    // Empty active probes
    let empty_ag = check_probe_agreement(
        &ProbeAgreementInput {
            monitor_id: m1,
            monitor_type: "Website",
            minimum_probe_agreement: Some(2),
            step: &step_map,
            reporting_probe_id: m2,
            current_verdict: &cur_verdict,
            assigned_probes: &[],
            now: monday_noon,
            async_ctx: None,
        },
        None,
    )
    .await;
    assert!(empty_ag.has_agreement);

    // Multi-probe with InMemoryProbeVerdictStore & CacheProbeVerdictStore
    let p_a = Uuid::new_v4();
    let p_b = Uuid::new_v4();
    let p_c = Uuid::new_v4();
    let p_d = Uuid::new_v4();
    let mem_store = InMemoryProbeVerdictStore::new();
    mem_store
        .set_verdicts(&[
            CompactProbeVerdict {
                probe_id: p_b.to_string().to_ascii_lowercase(),
                monitor_id: m1.to_string().to_ascii_lowercase(),
                step_id: "s1".to_string(),
                criteria_hash: hash.clone(),
                has_result: true,
                criteria_met_id: Some("c-down".to_string()),
                status_criteria_id: Some("c-down".to_string()),
                root_cause: Some("cached".to_string()),
                status_root_cause: Some("cached".to_string()),
                checked_at: monday_noon.timestamp_millis() - 10_000, // older than peer_log monitoredAt -> invalidated!
            },
            CompactProbeVerdict {
                probe_id: p_c.to_string().to_ascii_lowercase(),
                monitor_id: m1.to_string().to_ascii_lowercase(),
                step_id: "s1".to_string(),
                criteria_hash: hash,
                has_result: false,
                criteria_met_id: None,
                status_criteria_id: None,
                root_cause: None,
                status_root_cause: None,
                checked_at: monday_noon.timestamp_millis(),
            },
        ])
        .await;
    let assigned = vec![
        AssignedProbeRow {
            probe_id: p_a,
            probe_name: "A".to_string(),
            is_enabled: true,
            connection_status: Some("connected".to_string()),
            last_monitoring_log: None,
        },
        AssignedProbeRow {
            probe_id: p_b,
            probe_name: "B".to_string(),
            is_enabled: true,
            connection_status: Some("connected".to_string()),
            last_monitoring_log: Some(
                json!({ "s1": { "isOnline": false, "monitoredAt": monday_noon.to_rfc3339() } }),
            ),
        },
        AssignedProbeRow {
            probe_id: p_c,
            probe_name: "C".to_string(),
            is_enabled: true,
            connection_status: Some("connected".to_string()),
            last_monitoring_log: None,
        },
        AssignedProbeRow {
            probe_id: p_d,
            probe_name: "D".to_string(),
            is_enabled: true,
            connection_status: Some("disconnected".to_string()),
            last_monitoring_log: None,
        },
    ];
    let ag = check_probe_agreement(
        &ProbeAgreementInput {
            monitor_id: m1,
            monitor_type: "Website",
            minimum_probe_agreement: Some(2),
            step: &step_map,
            reporting_probe_id: p_a,
            current_verdict: &cur_verdict,
            assigned_probes: &assigned,
            now: monday_noon,
            async_ctx: None,
        },
        Some(&mem_store),
    )
    .await;
    assert!(ag.has_agreement);
    assert_eq!(ag.agreement_count, 2);

    let cache_store = CacheProbeVerdictStore::new(Arc::new(LocalCacheBackend::new(1024)));
    let _ = check_probe_agreement(
        &ProbeAgreementInput {
            monitor_id: m1,
            monitor_type: "Website",
            minimum_probe_agreement: Some(2),
            step: &step_map,
            reporting_probe_id: p_a,
            current_verdict: &cur_verdict,
            assigned_probes: &assigned,
            now: monday_noon,
            async_ctx: None,
        },
        Some(&cache_store),
    )
    .await;

    // --- evaluation_summary & OnCallPageTiming ---
    let mut sum = MonitorEvaluationSummary::new(monday_noon);
    sum.criteria_results.push(MonitorEvaluationCriteriaResult {
        criteria_id: Some("c1".to_string()),
        criteria_name: Some("C1".to_string()),
        filter_condition: "All".to_string(),
        met: true,
        message: "ok".to_string(),
        filters: Vec::new(),
    });
    sum.push_event(MonitorEvaluationEvent {
        event_type: "StatusChanged".to_string(),
        title: "Offline".to_string(),
        message: Some("went down".to_string()),
        at: Some(monday_noon),
        related_status_id: Some("st-down".to_string()),
        related_incident_id: None,
        related_alert_id: None,
        series_fingerprint: None,
        not_evaluated_reason: None,
    });
    let skipped_events = MonitorEvaluationSummary::describe_skipped_incoming_requests(
        &SkippedIncomingRequestsNote {
            over_limit: 5,
            over_request_limit: Some(2),
            request_limit: Some(100),
            over_byte_limit: Some(2),
            byte_limit: Some(10 * 1024 * 1024),
            after_failures: 1,
            attempts: 3,
        },
        monday_noon,
    );
    assert!(skipped_events.len() >= 3);
    for pause in [
        PauseReason::ManualIncident,
        PauseReason::ScheduledMaintenance,
        PauseReason::Disabled,
        PauseReason::Archived,
    ] {
        let ne = MonitorEvaluationSummary::not_evaluated_for_pause(monday_noon, pause);
        assert_eq!(ne.events.len(), 1);
    }
    let _ = MonitorEvaluationSummary::not_evaluated(monday_noon, "Disabled", "turned off");
    let _ = serde_json::to_value(&sum)?;
    let timing_res = OnCallPageTiming::run_with_check_received_at(
        Some(monday_noon - ChronoDuration::seconds(5)),
        monday_noon,
        async {
            let rec_start = OnCallPageTiming::current_record_start();
            let started = OnCallPageTiming::start_page(None, monday_noon);
            let encoded = started.to_cache_value();
            let decoded =
                ou_monitor::evaluation_summary::OnCallPageStartMoment::from_cache_value(&encoded);
            assert_eq!(decoded, Some(started));
            let cache_for_timing = LocalCacheBackend::new(64);
            let page_start = OnCallPageTiming::run_in_page_start(started, async {
                OnCallPageTiming::remember_page_start_of(&cache_for_timing, "notif-1").await;
                OnCallPageTiming::current_page_start()
            })
            .await;
            let taken = OnCallPageTiming::take_page_start_of(&cache_for_timing, "notif-1").await;
            assert!(taken.is_some());
            (rec_start, page_start)
        },
    )
    .await;
    assert!(timing_res.0.is_some_and(|m| m.started_at <= monday_noon));
    assert!(timing_res.1.is_some_and(|m| m.started_at <= monday_noon));

    // --- monitor_log pure & fence ---
    let mut env_map = HashMap::new();
    env_map.insert(
        "MONITOR_PROBE_LAST_LOG_PERSIST_INTERVAL_SECONDS".to_string(),
        "45".to_string(),
    );
    assert_eq!(
        last_log_persist_interval(&EnvSource::from_pairs(env_map)),
        Duration::from_secs(45)
    );
    let _ = last_log_persist_fence_key(m1, p_a, "s1");
    let fp1 = compute_probe_state_fingerprint(&json!({ "isOnline": true, "responseCode": 200 }));
    let fp2 = compute_probe_state_fingerprint(&json!({ "isOnline": false, "responseCode": 500 }));
    assert_ne!(fp1, fp2);
    let local_cache = Arc::new(LocalCacheBackend::new(1024));
    let fence =
        ProbeLastLogWriteFence::new(local_cache.clone(), local_cache, Duration::from_secs(60));
    assert_eq!(fence.interval(), Duration::from_secs(60));
    assert!(fence.should_persist(m1, p_a, "s1", &fp1).await);
    fence.refresh(m1, p_a, "s1", &fp1).await;
    assert!(!fence.should_persist(m1, p_a, "s1", &fp1).await);
    assert!(fence.should_persist(m1, p_a, "s1", &fp2).await);
    let _ = redact_check_for_log(&json!({ "responseBody": "secret" }), false);

    Ok(())
}

// ============================================================================
// 2. Live PG + CH: records/store email helpers, MonitorSweepEvaluationJob,
//    MonitorKeys custom/workflow lookups, monitor_log persistence & ClickHouse write
// ============================================================================

struct TestCh4 {
    _clustered: Option<ou_testkit::TestClickHouseDatabase>,
    standalone: Option<(ClickHouseClient, String)>,
    client: ClickHouseClient,
}

impl TestCh4 {
    async fn open() -> Result<Option<Self>, Box<dyn Error + Send + Sync>> {
        match fresh_clickhouse().await {
            Ok(Some((guard, client))) => Ok(Some(Self {
                _clustered: Some(guard),
                standalone: None,
                client,
            })),
            Ok(None) => Ok(None),
            Err(TestingError::ClickHouse(ClickHouseError::Schema(msg)))
                if msg.contains("no cluster named") =>
            {
                let Ok(url) = std::env::var("OU_TEST_CLICKHOUSE_URL") else {
                    return Ok(None);
                };
                if url.trim().is_empty() {
                    return Ok(None);
                }
                let admin = ClickHouseClient::new(ClickHouseConfig::new(url.clone()))?;
                let db = format!("ou_cov_m4_{}", Uuid::new_v4().simple());
                admin
                    .execute(&format!("CREATE DATABASE IF NOT EXISTS {db}"))
                    .await?;
                let mut cfg = ClickHouseConfig::new(url);
                cfg.database = db.clone();
                let client = ClickHouseClient::new(cfg)?;
                client
                    .execute(
                        "CREATE TABLE MonitorLogV4 (
                            _id String, createdAt DateTime, projectId String, monitorId String,
                            time DateTime64(9), logBody String, retentionDate DateTime
                        ) ENGINE = MergeTree() ORDER BY (projectId, monitorId, time)",
                    )
                    .await?;
                Ok(Some(Self {
                    _clustered: None,
                    standalone: Some((admin, db)),
                    client,
                }))
            }
            Err(e) => Err(Box::new(e)),
        }
    }
}

impl Drop for TestCh4 {
    fn drop(&mut self) {
        if let Some((admin, db)) = self.standalone.take() {
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    let _ = admin
                        .execute(&format!("DROP DATABASE IF EXISTS {db}"))
                        .await;
                });
            }
        }
    }
}

#[tokio::test]
async fn records_email_helpers_sweep_job_keys_and_monitor_log_live_pg_ch() -> TestResult {
    let Some((_pg_guard, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let Some(ch) = TestCh4::open().await? else {
        return Ok(());
    };
    let now = Utc::now();

    let project_id = Uuid::new_v4();
    let op_id = Uuid::new_v4();
    let inc_state_id = Uuid::new_v4();
    let inc_sev_id = Uuid::new_v4();
    let alert_state_id = Uuid::new_v4();
    let alert_sev_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'CovM4', $2)"#,
    )
    .bind(project_id)
    .bind(format!("covm4-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState", "isOfflineState") VALUES ($1, 1, $2, 'Op', $3, '#00ff00', 1, true, false)"#)
        .bind(op_id).bind(project_id).bind(format!("op-{}", op_id.simple())).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order", "isArchived") VALUES ($1, 1, $2, 'Sev1', $3, '#ff0000', 1, false)"#)
        .bind(inc_sev_id).bind(project_id).bind(format!("sev1-{}", inc_sev_id.simple())).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState") VALUES ($1, 1, $2, 'Open', $3, '#ff0000', 1, true, false, false)"#)
        .bind(inc_state_id).bind(project_id).bind(format!("open-{}", inc_state_id.simple())).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order", "isArchived") VALUES ($1, 1, $2, 'ASev1', $3, '#ff0000', 1, false)"#)
        .bind(alert_sev_id).bind(project_id).bind(format!("asev1-{}", alert_sev_id.simple())).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState") VALUES ($1, 1, $2, 'Triggered', '#ff0000', 1, true, false, false)"#)
        .bind(alert_state_id).bind(project_id).execute(&pool).await?;

    let mon_id = Uuid::new_v4();
    let probe_id = Uuid::new_v4();
    let empty_steps =
        json!({ "_type": "MonitorSteps", "value": { "monitorStepsInstanceArray": [] } });
    sqlx::query(r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps", "incomingEmailCustomLocalPart") VALUES ($1, 1, $2, 'EmMon', $3, $4, $5, $6, 'alerts-team')"#)
        .bind(mon_id).bind(project_id).bind(format!("em-{}", mon_id.simple()))
        .bind(monitor_type::INCOMING_EMAIL).bind(op_id).bind(&empty_steps)
        .execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "Probe" ("_id", "version", "projectId", "name", "slug", "key", "probeVersion", "connectionStatus") VALUES ($1, 1, $2, 'P4', $3, $4, '1.0.0', 'connected')"#)
        .bind(probe_id).bind(project_id).bind(format!("p4-{}", probe_id.simple())).bind(Uuid::new_v4().to_string())
        .execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "MonitorProbe" ("_id", "version", "projectId", "monitorId", "probeId", "isEnabled") VALUES ($1, 1, $2, $3, $4, true)"#)
        .bind(Uuid::new_v4()).bind(project_id).bind(mon_id).bind(probe_id)
        .execute(&pool).await?;

    // MonitorKeys custom local part & workflow lookups
    let keys = MonitorKeys::new(pool.clone(), KeySecrets::new("cov-m4-secret", None));
    assert!(keys
        .find_incoming_email_monitor_by_custom_local_part("   ")
        .await?
        .is_none());
    assert_eq!(
        keys.find_incoming_email_monitor_by_custom_local_part("ALERTS-TEAM")
            .await?
            .map(|m| m.monitor_id),
        Some(mon_id)
    );
    assert!(keys.has_custom_incoming_email_local_part(mon_id).await?);
    assert!(keys
        .find_workflow_by_incoming_email_key("not-a-uuid")
        .await?
        .is_none());

    // Records email helpers (Incident + Alert)
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let records = MonitorRecords::new(pool.clone(), service, &EnvSource::new());

    let inc_id = Uuid::new_v4();
    let alert_id = Uuid::new_v4();
    let fp_email = "email:msg-123";
    sqlx::query(r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "seriesFingerprint", "incidentNumber", "createdAt", "updatedAt") VALUES ($1, 1, $2, 'Mail Inc', $3, $4, $5, $6, 1, NOW(), NOW())"#)
        .bind(inc_id).bind(project_id).bind(format!("mail-inc-{}", inc_id.simple())).bind(inc_state_id).bind(inc_sev_id).bind(fp_email)
        .execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
        .bind(inc_id)
        .bind(mon_id)
        .execute(&pool)
        .await?;
    sqlx::query(r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "monitorId", "currentAlertStateId", "alertSeverityId", "seriesFingerprint", "alertNumber", "createdAt", "updatedAt") VALUES ($1, 1, $2, 'Mail Alert', $3, $4, $5, $6, 1, NOW(), NOW())"#)
        .bind(alert_id).bind(project_id).bind(mon_id).bind(alert_state_id).bind(alert_sev_id).bind(fp_email)
        .execute(&pool).await?;

    for (kind, rec_id, state_id) in [
        (RecordKind::Incident, inc_id, inc_state_id),
        (RecordKind::Alert, alert_id, alert_state_id),
    ] {
        assert!(
            records
                .has_any_record_for_fingerprint(kind, mon_id, fp_email)
                .await?
        );
        assert!(
            !records
                .has_any_record_for_fingerprint(kind, mon_id, "email:nope")
                .await?
        );
        assert!(records
            .find_open_records_by_fingerprints(kind, mon_id, &[], &[fp_email.to_string()])
            .await?
            .is_empty());
        let open = records
            .find_open_records_by_fingerprints(
                kind,
                mon_id,
                &[state_id.to_string()],
                &[fp_email.to_string()],
            )
            .await?;
        assert_eq!(open.len(), 1);
        assert_eq!(
            records
                .count_email_opened_in_last_hour(kind, mon_id, now)
                .await?,
            1
        );
        records
            .add_email_reply_internal_note(&EmailReplyNote {
                kind,
                project_id,
                record_id: rec_id,
                email_from: Some("a@b.com"),
                email_subject: Some("Re: Hi"),
                email_body: Some("body"),
                now,
            })
            .await?;
        records
            .add_email_reply_internal_note(&EmailReplyNote {
                kind,
                project_id,
                record_id: rec_id,
                email_from: Some("a@b.com"),
                email_subject: None,
                email_body: None,
                now,
            })
            .await?;
        records
            .add_email_reply_internal_note(&EmailReplyNote {
                kind,
                project_id,
                record_id: rec_id,
                email_from: None,
                email_subject: Some("Sub"),
                email_body: None,
                now,
            })
            .await?;
        records
            .add_email_reply_internal_note(&EmailReplyNote {
                kind,
                project_id,
                record_id: rec_id,
                email_from: None,
                email_subject: None,
                email_body: None,
                now,
            })
            .await?;
    }

    // MonitorLog persistence & ClickHouse write
    let log_writer = ClickHouseMonitorLogWriter::new(ch.client.clone());
    let rec = MonitorLogRecord {
        project_id,
        monitor_id: mon_id,
        evaluated_at: now,
        keep_response_content: true,
        retention_days: read_monitor_log_retention_days(&pool).await,
        check_payload: json!({ "isOnline": true }),
        monitor_summary: json!({ "name": "EmMon" }),
        evaluation_details: json!({ "met": false }),
        evaluation_summary: Some(MonitorEvaluationSummary::new(now)),
        monitor_type: Some(monitor_type::INCOMING_EMAIL.to_string()),
        configured_destination: None,
        is_not_evaluated: false,
    };
    assert!(rec.to_clickhouse_row().is_object());
    log_writer.write_log(&rec).await?;
    persist_probe_last_monitoring_log(
        &pool,
        mon_id,
        probe_id,
        "s1",
        &json!({ "isOnline": true }),
        true,
        now,
    )
    .await?;
    persist_server_monitor_response_with_options(
        &pool,
        mon_id,
        &json!({ "hostname": "h1" }),
        true,
        now,
    )
    .await?;
    persist_incoming_email_request(&pool, mon_id, &json!({ "emailSubject": "Hi" }), true, now)
        .await?;

    // MonitorSweepEvaluationJob across all 4 kinds + invalid inputs
    let core_store = Arc::new(InMemoryCoreStore::new());
    core_store
        .upsert_monitor(MonitorRecord {
            id: mon_id.to_string(),
            project_id: project_id.to_string(),
            name: "EmMon".to_string(),
            monitor_type: monitor_type::INCOMING_EMAIL.to_string(),
            current_monitor_status_id: op_id.to_string(),
            is_active: true,
            is_monitoring_off: false,
            ..MonitorRecord::default()
        })
        .await?;
    let core = Arc::new(CoreDomainState::with_in_memory_providers(
        CoreDomainConfig::default(),
        Arc::new(InMemoryAuthResolver::new("covm4-jwt")),
        core_store,
    ));
    let evaluator = PgMonitorEvaluator::new(
        pool.clone(),
        Arc::new(CoreStatusWriter::new(core)),
        records,
        Arc::new(LocalCacheBackend::new(1024)),
    );
    let ps_eval = Arc::new(ProbeStatusMonitorEvaluator::new(
        pool.clone(),
        evaluator.clone(),
    ));
    let sweep_job = MonitorSweepEvaluationJob::new(evaluator).with_probe_status(ps_eval);

    assert!(sweep_job.apply_at(&json!({ "kind": "unknown", "monitorId": mon_id.to_string(), "projectId": project_id.to_string() }), now).await.is_err());
    assert!(sweep_job.apply_at(&json!({ "kind": "incoming-email", "monitorId": "bad", "projectId": project_id.to_string() }), now).await.is_err());
    let _ = sweep_job
        .apply_at(&json!({ "kind": "incoming-email", "monitorId": mon_id.to_string(), "projectId": project_id.to_string(), "payload": {} }), now)
        .await;
    let _ = sweep_job
        .apply_at(&json!({ "kind": "server-monitor", "monitorId": mon_id.to_string(), "projectId": project_id.to_string(), "payload": { "hostname": "h1" } }), now)
        .await;
    let _ = sweep_job
        .apply_at(&json!({ "kind": "incoming-request", "monitorId": mon_id.to_string(), "projectId": project_id.to_string(), "payload": {} }), now)
        .await;
    let _ = sweep_job
        .apply_at(&json!({ "kind": "probe-status", "monitorId": mon_id.to_string(), "projectId": project_id.to_string() }), now)
        .await;

    Ok(())
}
