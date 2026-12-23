//! Precision behavioral & coverage tests for `ou-monitor` Batch M6 — closing remaining
//! uncovered branches across:
//! - `criteria/per_series.rs` (inactive activeHours in all 4 modes + SNMP wildcard Interface/TableRow/Transceiver)
//! - `network_device_walk.rs` (NetworkInterface INSERT + UPDATE + isMonitored + hydration)
//! - `snmp_trap_routing.rs` (DNS cache resolution + snmpEngineId exact & non-conflicting + step fallback)
//! - `records/store.rs` (`resolve_network_device_owners` + `with_run_feed`)
//! - `evaluator/{held,helpers}.rs` (verdict cache hit, last_log_fence skip, paused monitor `record_not_evaluated`, raw filters)
//! - `telemetry_monitor/{mod,metric_queries,queries}.rs` (LLM minimal SpanItemV3 fallback, Exceptions installs/exclusions,
//!   Metrics baseline unit conversion, deferred ReceivingCoverage plan)
//! - `infra_scoping.rs` (MetricBaselineHourly MV fallback, all 12 resource tables, watchlist target* & glob escaping)
//! - `metric_formula.rs`, `history.rs`, `monitor_metrics.rs`, `probe_store.rs`, `probe_extras.rs`,
//!   `probe_agreement.rs`, `probe_behind.rs`, `syslog_device_matcher.rs`, `probe_flow_syslog.rs`,
//!   `subscription_confirmation.rs`, `evidence_redaction.rs`, `grouping.rs`, `receiving_coverage.rs`

use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, TimeZone, Utc};
use fred::interfaces::KeysInterface as _;
use ou_base_api::InMemoryAuthResolver;
use ou_cache::{LocalCacheBackend, ValkeyCacheBackend};
use ou_config::EnvSource;
use ou_db_ch::testing::{fresh_clickhouse, TestingError};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig, ClickHouseError};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    CreateBy, DbError, HookContext, ModelHooks, OnCreate, PgHookRegistry, PgRow, PgService,
    PgServiceConfig, SqlxPgExecutor,
};
use ou_domain_core::{
    CoreDomainConfig, CoreDomainState, InMemoryCoreStore, MonitorRecord, MonitorStore,
};
use ou_monitor::active_hours::is_criteria_active;
use ou_monitor::criteria::{
    judge_certificate_filter, judge_step, judge_step_async, AsyncJudgeContext, JudgedMonitor,
    StepVerdict, INCOMING_REQUEST,
};
use ou_monitor::criteria_types::monitor_type;
use ou_monitor::evaluator::{CoreStatusWriter, PgMonitorEvaluator};
use ou_monitor::evidence_redaction::{hide_secret_values, to_stored_check};
use ou_monitor::grouping::{decide_for_matched_criteria, GroupingDecision};
use ou_monitor::history::{
    evaluate_over_time_filter, metric_name_for_filter, CriteriaInEffect,
    InMemoryMonitorSeriesReader, SeriesSample,
};
use ou_monitor::incoming_request_stores::{
    IncomingRequestLatestPayloadStore, IncomingRequestPendingStore, IncomingRequestReceivedAtStore,
    PendingRequestLimits,
};
use ou_monitor::incoming_secrets::SecretGate;
use ou_monitor::infra_scoping::{
    compile_security_watchlist_clauses, fetch_metric_anomaly_baseline, resolve_infra_scope,
};
use ou_monitor::js_expression::evaluate_javascript_expression;
use ou_monitor::metric_eval::{iso_hour_of_week, to_stored_hour_of_week};
use ou_monitor::metric_formula::{
    evaluate_metric_formula, evaluate_promql_query, MetricPoint, NamedMetricSeries,
};
use ou_monitor::monitor_keys::KeySecrets;
use ou_monitor::monitor_log::{
    persist_server_monitor_response, ClickHouseMonitorLogWriter, MonitorLogRecord,
    ProbeLastLogWriteFence,
};
use ou_monitor::monitor_metrics::{
    extract_monitor_metric_points, serialize_metric_points_ndjson, MonitorMetricPoint,
};
use ou_monitor::network_device_walk::process_network_device_poll;
use ou_monitor::probe_agreement::{
    check_probe_agreement, probe_verdict_cache_key, AssignedProbeRow, CacheProbeVerdictStore,
    CompactProbeVerdict, InMemoryProbeVerdictStore, ProbeAgreementInput, ProbeVerdictStore,
    ValkeyProbeVerdictStore,
};
use ou_monitor::probe_behind::{register_probe_behind_executor, ProbeBehindExecutor};
use ou_monitor::probe_extras::{
    ProbeAuthCache, ProbePendingWorkHints, ProbeSchedulingMetrics, ProbeUpdateEffects,
};
use ou_monitor::probe_flow_syslog::{build_network_flow_v1_rows, build_probe_syslog_logs};
use ou_monitor::probe_store::PgProbeStore;
use ou_monitor::receiving_coverage::{
    get_latest_overlapping_end, ReceivingCoverage, ReceivingGap, ReceivingGapReason,
};
use ou_monitor::records::MonitorRecords;
use ou_monitor::schedule::next_execution;
use ou_monitor::snmp_trap_routing::process_snmp_trap;
use ou_monitor::subscription_confirmation::{
    apply_fields_to_keep, find as find_sub_confirmation, get_fields_to_keep,
    has_expired as sub_confirmation_expired, IncomingRequestSubscriptionConfirmation,
};
use ou_monitor::syslog_device_matcher::{
    find_syslog_device_in_project, ProjectDeviceIndex, ProjectDeviceRow,
};
use ou_monitor::telemetry_monitor::{ProbeStatusMonitorEvaluator, TelemetryMonitorEvaluator};
use ou_network_events::syslog::vendor::SyslogDeviceIdentity;
use ou_workers::catalog::DomainExecutorRegistry;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, HashMap};
use std::error::Error;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;
const METRIC_TABLE: &str = "MetricItemV3";

fn obj(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

// ============================================================================
// 1. Pure + Valkey: per_series inactive/wildcards, history, monitor_metrics,
//    metric_formula errors, probe_agreement, probe_extras, subscription_confirmation,
//    evidence_redaction, grouping, receiving_coverage
// ============================================================================

#[tokio::test]
async fn per_series_wildcards_agreement_extras_redaction_and_sub_confirmation() -> TestResult {
    let monday_noon = Utc
        .with_ymd_and_hms(2026, 6, 15, 12, 0, 0)
        .single()
        .ok_or("ts")?;
    let pid = Uuid::new_v4();
    let mid = Uuid::new_v4();
    let empty_steps = json!({});
    let cie = CriteriaInEffect::default();

    let inactive_hours = json!({
        "restrictionType": "Daily",
        "dayRestrictionTimes": { "startTime": "22:00", "endTime": "23:00" }
    });

    // Helper building properly wrapped MonitorStep with MonitorCriteria + MonitorCriteriaInstance
    let make_step = |filters: Value, inactive: bool| {
        let mut crit = json!({
            "id": "c-ps",
            "name": "PS Crit",
            "filterCondition": "All",
            "filters": filters,
            "changeMonitorStatus": true,
            "monitorStatusId": "st-down"
        });
        if inactive {
            crit["activeHoursTimezone"] = json!("UTC");
            crit["activeHours"] = inactive_hours.clone();
        }
        obj(json!({
            "id": "s1",
            "monitorCriteria": {
                "_type": "MonitorCriteria",
                "value": {
                    "monitorCriteriaInstanceArray": [{
                        "_type": "MonitorCriteriaInstance",
                        "value": crit
                    }]
                }
            }
        }))
    };

    // 1. Metric per-series inactive criteria
    let ctx_m = AsyncJudgeContext {
        monitor: JudgedMonitor {
            monitor_type: monitor_type::METRICS,
            now: monday_noon,
        },
        project_id: pid,
        monitor_id: mid,
        probe_id: None,
        monitoring_interval: None,
        monitor_steps: &empty_steps,
        keep_response_content: true,
        series_reader: None,
        criteria_in_effect: Some(&cie),
        receiving_coverage: None,
    };
    let step_m_inact = make_step(
        json!([{ "checkOn": "Metric Value", "filterType": "Greater Than", "value": 1 }]),
        true,
    );
    let (_, sm) = judge_step_async(
        &ctx_m,
        &step_m_inact,
        &json!({ "metricResult": [{ "data": [{ "value": 10.0, "attributes": { "host": "h1" } }] }] }),
    )
    .await?;
    assert!(sm
        .criteria_results
        .iter()
        .any(|c| c.message.contains("active") || !c.met));

    // 2. Grouped per-series inactive criteria
    let ctx_g = AsyncJudgeContext {
        monitor: JudgedMonitor {
            monitor_type: monitor_type::LOGS,
            now: monday_noon,
        },
        ..ctx_m
    };
    let step_g_inact = make_step(
        json!([{ "checkOn": "Log Count", "filterType": "Greater Than", "value": 1 }]),
        true,
    );
    let (_, sg) = judge_step_async(
        &ctx_g,
        &step_g_inact,
        &json!({ "groupedSeries": [{ "fingerprint": "fp1", "labels": { "svc": "api" }, "value": 10.0 }] }),
    )
    .await?;
    assert!(!sg.criteria_results.is_empty());

    // 3. Server Disk per-series inactive criteria
    let ctx_srv = AsyncJudgeContext {
        monitor: JudgedMonitor {
            monitor_type: monitor_type::SERVER,
            now: monday_noon,
        },
        ..ctx_m
    };
    let step_srv_inact = make_step(
        json!([{
            "checkOn": "Disk Usage (in %)",
            "filterType": "Greater Than",
            "value": 80,
            "serverMonitorOptions": { "diskPath": "*" }
        }]),
        true,
    );
    let (_, ssrv) = judge_step_async(
        &ctx_srv,
        &step_srv_inact,
        &json!({
            "basicInfrastructureMetrics": {
                "diskMetrics": [{ "diskPath": "/var", "percentUsed": 95.0 }]
            }
        }),
    )
    .await?;
    assert!(!ssrv.criteria_results.is_empty());

    // 4. NetworkDevice wildcard Interface, TableRow (object-keyed tables!), and Transceiver (inactive + active)
    let ctx_nd = AsyncJudgeContext {
        monitor: JudgedMonitor {
            monitor_type: monitor_type::NETWORK_DEVICE,
            now: monday_noon,
        },
        ..ctx_m
    };
    let nd_payload = json!({
        "snmpResponse": {
            "interfaces": [{
                "ifIndex": 1,
                "name": "Gi0/1",
                "operStatus": 2,
                "adminStatus": 1,
                "utilizationPercent": 90.0,
                "errorsPerSecond": 5.0
            }],
            "tables": {
                "ifTable": {
                    "rows": [{ "index": "1", "name": "Gi0/1", "status": "down", "value": 99.0 }]
                }
            },
            "transceivers": [{
                "interfaceName": "Gi0/1",
                "isPresent": true,
                "hasAlarm": true,
                "hasWarning": true,
                "rxPowerDbm": -25.0
            }]
        }
    });
    for (filters, inactive) in [
        (
            json!([{ "checkOn": "SNMP Interface Is Down", "filterType": "True", "snmpMonitorOptions": { "interfaceName": "*" } }]),
            true,
        ),
        (
            json!([{ "checkOn": "SNMP Interface Is Down", "filterType": "True", "snmpMonitorOptions": { "interfaceName": "*" } }]),
            false,
        ),
        (
            json!([{ "checkOn": "SNMP Table Value", "filterType": "Greater Than", "value": 50, "snmpMonitorOptions": { "tableKey": "ifTable", "tableRow": "*", "column": "value" } }]),
            true,
        ),
        (
            json!([{ "checkOn": "SNMP Table Value", "filterType": "Greater Than", "value": 50, "snmpMonitorOptions": { "tableKey": "ifTable", "tableRow": "*", "column": "value" } }]),
            false,
        ),
        (
            json!([{ "checkOn": "SNMP Transceiver Alarm", "filterType": "True", "snmpMonitorOptions": { "interfaceName": "*" } }]),
            true,
        ),
        (
            json!([{ "checkOn": "SNMP Transceiver Alarm", "filterType": "True", "snmpMonitorOptions": { "interfaceName": "*" } }]),
            false,
        ),
    ] {
        let step = make_step(filters, inactive);
        let (_, sum) = judge_step_async(&ctx_nd, &step, &nd_payload).await?;
        assert!(!sum.criteria_results.is_empty());
    }

    // --- history.rs: metric_name_for_filter & evaluate_over_time_filter operators + decimal rounding ---
    for co in [
        "CPU IO Wait (in %)",
        "Memory Usage (in %)",
        "Device Is Reachable (ICMP)",
        "ICMP Response Time (in ms)",
    ] {
        assert!(
            metric_name_for_filter(&obj(json!({ "checkOn": co }))).is_some(),
            "missing metric name for {co}"
        );
    }
    let series_reader = InMemoryMonitorSeriesReader::new();
    series_reader.push(
        mid,
        "oneuptime.monitor.response.time",
        SeriesSample {
            time: monday_noon - ChronoDuration::minutes(2),
            value: 12.3456,
            probe_id: None,
        },
        HashMap::new(),
    );
    series_reader.push(
        mid,
        "oneuptime.monitor.response.time",
        SeriesSample {
            time: monday_noon - ChronoDuration::minutes(1),
            value: 12.3456,
            probe_id: None,
        },
        HashMap::new(),
    );
    for ft in [
        "Less Than Or Equal To",
        "Equal To",
        "Not Equal To",
        "Greater Than Or Equal To",
    ] {
        let f = obj(json!({
            "checkOn": "Response Time (in ms)",
            "filterType": ft,
            "value": 12.3456,
            "eveluateOverTime": true,
            "evaluateOverTimeOptions": {
                "timeValueInMinutes": 5,
                "evaluateOverTimeType": "All Values"
            }
        }));
        let _ =
            evaluate_over_time_filter(&series_reader, pid, mid, &f, None, None, monday_noon).await;
    }

    // --- metric_formula syntax error branches ---
    for bad_f in ["1.2.3", "$ + 1", "+ * 2", "((1 + 2)", "1 + )"] {
        assert!(
            evaluate_metric_formula(bad_f, &[]).is_err(),
            "expected error for {bad_f}"
        );
    }

    // --- monitor_metrics: long DNS answer truncation, bool/number attrs, ONLINE Sum ---
    let long_answers: Vec<Value> = (0..40)
        .map(|i| json!({ "value": format!("192.0.2.{i}.long.example.com") }))
        .collect();
    let dns_pts = extract_monitor_metric_points(
        "DNS",
        pid,
        mid,
        Some("DnsMon"),
        None,
        None,
        None,
        &json!({
            "isOnline": true,
            "dnsResponse": { "records": long_answers },
            "customBool": true,
            "customNum": 42
        }),
        monday_noon,
        7,
    );
    assert!(!dns_pts.is_empty());

    // --- probe_agreement: Debug + Default + reporting verdict None + live ValkeyProbeVerdictStore ---
    let mem_v = InMemoryProbeVerdictStore::default();
    let cache_v = CacheProbeVerdictStore::new(Arc::new(LocalCacheBackend::new(64)));
    let _ = format!("{mem_v:?} {cache_v:?}");
    let ag_step = make_step(
        json!([{ "checkOn": "Is Online", "filterType": "False" }]),
        false,
    );
    let ag_probes = [
        AssignedProbeRow {
            probe_id: pid,
            probe_name: "P1".to_string(),
            is_enabled: true,
            connection_status: Some("connected".to_string()),
            last_monitoring_log: None,
        },
        AssignedProbeRow {
            probe_id: Uuid::new_v4(),
            probe_name: "P2".to_string(),
            is_enabled: true,
            connection_status: Some("connected".to_string()),
            last_monitoring_log: None,
        },
    ];
    let ag_none = check_probe_agreement(
        &ProbeAgreementInput {
            monitor_id: mid,
            monitor_type: "Website",
            minimum_probe_agreement: Some(2),
            step: &ag_step,
            reporting_probe_id: pid,
            current_verdict: &StepVerdict::default(),
            assigned_probes: &ag_probes,
            now: monday_noon,
            async_ctx: None,
        },
        Some(&mem_v),
    )
    .await;
    assert!(!ag_none.has_agreement);

    if let Some(url) = ou_testkit::service_url("OU_TEST_VALKEY_URL")? {
        let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
        let vk_v = ValkeyProbeVerdictStore::new(valkey.client().clone());
        let _ = format!("{vk_v:?}");
        let vk_pid = Uuid::new_v4().to_string();
        let vk_mid = Uuid::new_v4().to_string();
        vk_v.set_verdicts(&[CompactProbeVerdict {
            probe_id: vk_pid.clone(),
            monitor_id: vk_mid.clone(),
            step_id: "s1".to_string(),
            criteria_hash: "h1".to_string(),
            has_result: true,
            criteria_met_id: Some("c1".to_string()),
            status_criteria_id: Some("c1".to_string()),
            root_cause: Some("down".to_string()),
            status_root_cause: Some("down".to_string()),
            checked_at: monday_noon.timestamp_millis(),
        }])
        .await;
        let got = vk_v
            .get_verdicts(&vk_mid, "s1", std::slice::from_ref(&vk_pid), "h1")
            .await;
        assert_eq!(got.len(), 1);
        let key = probe_verdict_cache_key(&vk_mid, "s1", &vk_pid);
        let _: i64 = valkey.client().del(key).await.unwrap_or(0);
    }

    // --- probe_extras: Default, ProbeUpdateEffects, ensure_publishing ---
    let auth_c = ProbeAuthCache::default();
    let _ = format!("{auth_c:?}");
    let effects = ProbeUpdateEffects::new(auth_c);
    effects
        .on_update_success(&pid.to_string(), &obj(json!({ "isGlobalProbe": true })))
        .await;
    effects
        .on_update_success(
            &pid.to_string(),
            &obj(json!({ "projectId": pid.to_string() })),
        )
        .await;
    effects
        .on_update_success(
            &pid.to_string(),
            &obj(json!({ "deletedAt": monday_noon.to_rfc3339() })),
        )
        .await;
    let sched_m = ProbeSchedulingMetrics::new("replica-1");
    sched_m.ensure_publishing();

    // --- subscription_confirmation (AWS SNS + Azure Event Grid) ---
    let sns_body = json!({
        "Type": "SubscriptionConfirmation",
        "SubscribeURL": "https://sns.us-east-1.amazonaws.com/?Action=ConfirmSubscription&TopicArn=arn:aws:sns:us-east-1:123456789012:alerts&Token=abc123",
        "TopicArn": "arn:aws:sns:us-east-1:123456789012:alerts",
        "Token": "abc123"
    });
    let found_sub = find_sub_confirmation(&sns_body);
    assert!(found_sub.is_some());
    let keep = get_fields_to_keep(&sns_body);
    let _ = apply_fields_to_keep(
        &json!({ "Type": "SubscriptionConfirmation", "SubscribeURL": "[REDACTED]" }),
        &keep,
    );
    if let Some(sub) = found_sub {
        assert!(!sub_confirmation_expired(&sub, monday_noon));
        let old = IncomingRequestSubscriptionConfirmation {
            expires_at: Some(monday_noon - ChronoDuration::days(10)),
            ..sub
        };
        assert!(sub_confirmation_expired(&old, monday_noon));
    }
    let eg_body = json!([{
        "eventType": "Microsoft.EventGrid.SubscriptionValidationEvent",
        "data": { "validationUrl": "https://rp-eastus.eventgrid.azure.net:553/eventsubscriptions/test/validate?id=123" }
    }]);
    let _ = find_sub_confirmation(&eg_body);
    let _ = get_fields_to_keep(&eg_body);

    // --- evidence_redaction extra branches (doubled [REDACTED]], Number, _type/value, plain URL) ---
    let _ = hide_secret_values(
        &json!({
            "bracketed": "prefix [secretval123] suffix",
            "num": 123456,
            "wrapped": { "_type": "URL", "value": "https://example.com/secretval123" },
            "plainUrl": "https://example.com/no-creds"
        }),
        &["secretval123".to_string()],
    );
    let _ = to_stored_check(
        &json!({ "responseBody": "https://plain.example.com/path" }),
        Some("Website"),
        Some("https://plain.example.com/path"),
        true,
        false,
    );

    // --- grouping extra branches (not configured -> WholeMonitor None; invalid path recovered/firing; non-array recovered/firing) ---
    assert!(matches!(
        decide_for_matched_criteria(&json!({ "requestBody": {} }), &Map::new(), false),
        GroupingDecision::WholeMonitor {
            root_cause_note: None
        }
    ));
    let bad_path_grp = obj(json!({
        "id": "c-bp",
        "incidentGrouping": { "groupByJSONPath": "requestBody", "recoveryPath": "status", "recoveryValue": "ok" }
    }));
    let _ = decide_for_matched_criteria(
        &json!({ "requestBody": { "status": "ok" } }),
        &bad_path_grp,
        false,
    );
    let _ = decide_for_matched_criteria(
        &json!({ "requestBody": { "status": "bad" } }),
        &bad_path_grp,
        false,
    );
    let arr_grp = obj(json!({
        "id": "c-arr",
        "incidentGrouping": { "groupByJSONPath": "items[*].id", "recoveryPath": "status", "recoveryValue": "ok" }
    }));
    let _ = decide_for_matched_criteria(
        &json!({ "requestBody": { "items": "not-array", "status": "ok" } }),
        &arr_grp,
        false,
    );
    let _ = decide_for_matched_criteria(
        &json!({ "requestBody": { "items": "not-array", "status": "bad" } }),
        &arr_grp,
        false,
    );

    // --- receiving_coverage pure helpers ---
    let gaps = vec![ReceivingGap {
        starts_at: monday_noon - ChronoDuration::minutes(10),
        ends_at: monday_noon - ChronoDuration::minutes(2),
        reason: ReceivingGapReason::NotReceiving,
    }];
    assert!(get_latest_overlapping_end(
        &gaps,
        monday_noon - ChronoDuration::minutes(15),
        monday_noon
    )
    .is_some());
    assert!(get_latest_overlapping_end(
        &gaps,
        monday_noon + ChronoDuration::minutes(1),
        monday_noon + ChronoDuration::minutes(5)
    )
    .is_none());

    // --- syslog_device_matcher pure helpers ---
    let idx_empty = ProjectDeviceIndex::from_rows(&[]);
    assert!(idx_empty.is_empty());
    assert_eq!(idx_empty.len(), 0);
    let idx_one = ProjectDeviceIndex::from_rows(&[ProjectDeviceRow {
        id: mid,
        project_id: pid,
        name: Some("Sw1".to_string()),
        hostname: Some("10.0.0.1".to_string()),
        other_addresses: None,
        dns_name: None,
        discovered_name: None,
        mac_address: Some("aa:bb:cc:dd:ee:ff".to_string()),
        serial_number: Some("SN-1".to_string()),
        sys_name: Some("sw1.corp".to_string()),
        sys_descr: None,
        sys_object_id: None,
        vendor: None,
    }]);
    assert_eq!(idx_one.len(), 1);
    assert!(!idx_one.is_empty());

    Ok(())
}

// ============================================================================
// 2. Live PG + CH: NetworkInterface INSERT/UPDATE, SNMP trap DNS/engineId,
//    resolve_network_device_owners, verdict cache + last_log_fence + paused monitor,
//    MetricBaselineHourly MV fallback, all 12 infra_scoping resource tables,
//    TelemetryMonitorEvaluator (LLM minimal fallback, Exceptions, Metrics baselines,
//    deferred ReceivingCoverage), ProbeBehindExecutor, PgProbeStore extras, syslog relay
// ============================================================================

struct TestCh6 {
    _clustered: Option<ou_testkit::TestClickHouseDatabase>,
    standalone: Option<(ClickHouseClient, String)>,
    client: ClickHouseClient,
}

impl TestCh6 {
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
                let db = format!("ou_cov_m6_{}", Uuid::new_v4().simple());
                admin
                    .execute(&format!("CREATE DATABASE IF NOT EXISTS {db}"))
                    .await?;
                let mut cfg = ClickHouseConfig::new(url);
                cfg.database = db.clone();
                let client = ClickHouseClient::new(cfg)?;
                for ddl in [
                    "CREATE TABLE MetricItemV3 (
                        _id String, createdAt DateTime, projectId String, serviceId String,
                        primaryEntityId String, primaryEntityType String, name String,
                        metricPointType String, time DateTime64(9), value Float64,
                        attributes Map(String, String), retentionDate DateTime
                    ) ENGINE = MergeTree() ORDER BY (projectId, name, time)",
                    "CREATE TABLE MetricBaselineHourly (
                        projectId String, name String, hourOfWeek UInt8, day Date,
                        sampleCountState AggregateFunction(count, Float64),
                        meanState AggregateFunction(avg, Float64),
                        stddevState AggregateFunction(stddevPop, Float64),
                        medianState AggregateFunction(quantileBFloat16(0.5), Float64),
                        minObsState AggregateFunction(min, Float64),
                        maxObsState AggregateFunction(max, Float64)
                    ) ENGINE = AggregatingMergeTree() ORDER BY (projectId, name, hourOfWeek, day)",
                    "CREATE TABLE MonitorLogV4 (
                        _id String, createdAt DateTime, projectId String, monitorId String,
                        time DateTime64(9), logBody String, retentionDate DateTime
                    ) ENGINE = MergeTree() ORDER BY (projectId, monitorId, time)",
                    "CREATE TABLE SpanItemV3 (
                        _id String, createdAt DateTime, projectId String, serviceId String,
                        startTime DateTime64(9), durationUnixNano UInt64, statusCode UInt8,
                        name String, kind String, attributes Map(String, String),
                        retentionDate DateTime
                    ) ENGINE = MergeTree() ORDER BY (projectId, startTime)",
                    "CREATE TABLE ExceptionItemV3 (
                        _id String, createdAt DateTime, projectId String, serviceId String,
                        time DateTime64(9), fingerprint String, exceptionType String,
                        message String, attributes Map(String, String), retentionDate DateTime
                    ) ENGINE = MergeTree() ORDER BY (projectId, time)",
                ] {
                    client.execute(ddl).await?;
                }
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

impl Drop for TestCh6 {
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

struct StateHooks6 {
    pool: PgPool,
}

#[async_trait]
impl ModelHooks for StateHooks6 {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let table = ctx.table.table_name;
        if table == "Incident" || table == "Alert" {
            let (st, col) = if table == "Incident" {
                ("IncidentState", "currentIncidentStateId")
            } else {
                ("AlertState", "currentAlertStateId")
            };
            let pid = create_by
                .data
                .get("projectId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok());
            let created: Option<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                r#"SELECT "_id" FROM "{st}" WHERE "projectId" = $1 AND "isCreatedState" = true"#
            )))
            .bind(pid)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| DbError::Database(e.to_string()))?;
            create_by.data.insert(col.to_string(), json!(created));
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        Ok(created)
    }
}

#[tokio::test]
async fn live_pg_ch_network_walk_traps_mv_baseline_telemetry_and_probe_store_extras() -> TestResult
{
    let Some((_pg_guard, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let Some(ch) = TestCh6::open().await? else {
        return Ok(());
    };
    let now = Utc::now();

    let project_id = Uuid::new_v4();
    let op_id = Uuid::new_v4();
    let down_id = Uuid::new_v4();
    let inc_open = Uuid::new_v4();
    let inc_res = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let alert_open = Uuid::new_v4();
    let alert_res = Uuid::new_v4();
    let alert_sev = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    let probe_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'CovM6', $2)"#,
    )
    .bind(project_id)
    .bind(format!("covm6-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState", "isOfflineState") VALUES ($1, 1, $2, 'Op', $3, '#00ff00', 1, true, false)"#)
        .bind(op_id).bind(project_id).bind(format!("op-{}", op_id.simple())).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState", "isOfflineState") VALUES ($1, 1, $2, 'Down', $3, '#ff0000', 2, false, true)"#)
        .bind(down_id).bind(project_id).bind(format!("dn-{}", down_id.simple())).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order", "isArchived") VALUES ($1, 1, $2, 'Sev1', $3, '#ff0000', 1, false)"#)
        .bind(inc_sev).bind(project_id).bind(format!("s1-{}", inc_sev.simple())).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState") VALUES ($1, 1, $2, 'Open', $3, '#ff0000', 1, true, false, false)"#)
        .bind(inc_open).bind(project_id).bind(format!("io-{}", inc_open.simple())).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState") VALUES ($1, 1, $2, 'Res', $3, '#00ff00', 2, false, false, true)"#)
        .bind(inc_res).bind(project_id).bind(format!("ir-{}", inc_res.simple())).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order", "isArchived") VALUES ($1, 1, $2, 'AS1', $3, '#ff0000', 1, false)"#)
        .bind(alert_sev).bind(project_id).bind(format!("as1-{}", alert_sev.simple())).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState") VALUES ($1, 1, $2, 'Trig', '#ff0000', 1, true, false, false)"#)
        .bind(alert_open).bind(project_id).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState") VALUES ($1, 1, $2, 'Res', '#00ff00', 2, false, false, true)"#)
        .bind(alert_res).bind(project_id).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "User" ("_id", "version", "email", "slug") VALUES ($1, 1, $2, $3)"#)
        .bind(user_id)
        .bind(format!("u6-{}@example.com", user_id.simple()))
        .bind(format!("u6-{}", user_id.simple()))
        .execute(&pool)
        .await?;
    sqlx::query(r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'T6', $3)"#)
        .bind(team_id).bind(project_id).bind(format!("t6-{}", team_id.simple())).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "Probe" ("_id", "version", "projectId", "name", "slug", "key", "probeVersion", "connectionStatus") VALUES ($1, 1, $2, 'P6', $3, $4, '1.0.0', 'connected')"#)
        .bind(probe_id).bind(project_id).bind(format!("p6-{}", probe_id.simple())).bind(Uuid::new_v4().to_string())
        .execute(&pool).await?;

    let mut hooks = PgHookRegistry::new();
    let hook_impl = Arc::new(StateHooks6 { pool: pool.clone() });
    for t in [
        "Incident",
        "Alert",
        "IncidentStateTimeline",
        "AlertStateTimeline",
    ] {
        hooks.register(t, hook_impl.clone())?;
    }
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ));
    let records = MonitorRecords::new(pool.clone(), Arc::clone(&service), &EnvSource::new())
        .with_clickhouse(ch.client.clone());
    let core_store = Arc::new(InMemoryCoreStore::new());
    let core = Arc::new(CoreDomainState::with_in_memory_providers(
        CoreDomainConfig::default(),
        Arc::new(InMemoryAuthResolver::new("covm6-jwt")),
        core_store.clone(),
    ));
    let local_cache = Arc::new(LocalCacheBackend::new(2048));
    let rec_cov = ReceivingCoverage::new(pool.clone());
    let _ = format!("{rec_cov:?}");
    rec_cov.clear_cache();

    let evaluator = PgMonitorEvaluator::new(
        pool.clone(),
        Arc::new(CoreStatusWriter::new(core)),
        records,
        local_cache.clone(),
    )
    .with_clickhouse(ch.client.clone())
    .with_cache(local_cache.clone())
    .with_last_log_fence(ProbeLastLogWriteFence::new(
        local_cache.clone(),
        local_cache.clone(),
        Duration::from_secs(60),
    ))
    .with_secret_values_hidden(KeySecrets::new("covm6-secret", None))
    .with_monitor_log_writer(Arc::new(ClickHouseMonitorLogWriter::new(ch.client.clone())))
    .with_receiving_coverage(rec_cov);

    // --- 1. NetworkDevice with probeId + DNS hostname ("localhost") + 2nd device (non-conflicting engineId) + networkDeviceMonitor owners ---
    let dev1 = Uuid::new_v4();
    let dev2 = Uuid::new_v4();
    let nd_mon = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "NetworkDevice" ("_id", "version", "projectId", "probeId", "name", "slug", "hostname", "snmpEngineId") VALUES ($1, 1, $2, $3, 'SwPrimary', $4, 'localhost', '80001f8801020304')"#)
        .bind(dev1).bind(project_id).bind(probe_id).bind(format!("sw1-{}", dev1.simple())).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "NetworkDevice" ("_id", "version", "projectId", "probeId", "name", "slug", "hostname") VALUES ($1, 1, $2, $3, 'SwSecondary', $4, 'localhost')"#)
        .bind(dev2).bind(project_id).bind(probe_id).bind(format!("sw2-{}", dev2.simple())).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "NetworkDeviceOwnerUser" ("_id", "version", "projectId", "networkDeviceId", "userId") VALUES ($1, 1, $2, $3, $4)"#)
        .bind(Uuid::new_v4()).bind(project_id).bind(dev1).bind(user_id).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "NetworkDeviceOwnerTeam" ("_id", "version", "projectId", "networkDeviceId", "teamId") VALUES ($1, 1, $2, $3, $4)"#)
        .bind(Uuid::new_v4()).bind(project_id).bind(dev1).bind(team_id).execute(&pool).await?;

    let nd_steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-nd6",
                    "networkDeviceMonitor": { "networkDeviceId": dev1.to_string() },
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [{
                                "_type": "MonitorCriteriaInstance",
                                "value": {
                                    "id": "crit-nd6",
                                    "name": "Dev Down",
                                    "filterCondition": "All",
                                    "filters": [{ "checkOn": "Is Online", "filterType": "True" }],
                                    "changeMonitorStatus": true,
                                    "monitorStatusId": down_id.to_string(),
                                    "createIncidents": true,
                                    "incidents": [{
                                        "id": Uuid::new_v4().to_string(),
                                        "title": "Switch Down",
                                        "incidentSeverityId": inc_sev.to_string()
                                    }]
                                }
                            }]
                        }
                    }
                }
            }]
        }
    });
    sqlx::query(r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps") VALUES ($1, 1, $2, 'NdMon6', $3, $4, $5, $6)"#)
        .bind(nd_mon).bind(project_id).bind(format!("nd6-{}", nd_mon.simple()))
        .bind(monitor_type::NETWORK_DEVICE).bind(op_id).bind(&nd_steps)
        .execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "MonitorProbe" ("_id", "version", "projectId", "monitorId", "probeId", "isEnabled") VALUES ($1, 1, $2, $3, $4, true)"#)
        .bind(Uuid::new_v4()).bind(project_id).bind(nd_mon).bind(probe_id).execute(&pool).await?;
    core_store
        .upsert_monitor(MonitorRecord {
            id: nd_mon.to_string(),
            project_id: project_id.to_string(),
            name: "NdMon6".to_string(),
            monitor_type: monitor_type::NETWORK_DEVICE.to_string(),
            current_monitor_status_id: op_id.to_string(),
            is_active: true,
            is_monitoring_off: false,
            ..MonitorRecord::default()
        })
        .await?;

    // Walk 1 inserts NetworkInterface (with `interfaceIndex`) + opens incident (hitting resolve_network_device_owners!)
    let walk1 = json!({
        "networkDeviceId": dev1.to_string(),
        "isOnline": true,
        "snmpResponse": {
            "isOnline": true,
            "sysName": "SwPrimary",
            "interfaces": [
                {
                    "interfaceIndex": 1,
                    "name": "Gi0/1",
                    "alias": "Uplink",
                    "adminStatus": 1,
                    "operStatus": 2,
                    "speedInBitsPerSecond": 1_000_000_000.0,
                    "inBitsPerSecond": 500_000_000.0,
                    "outBitsPerSecond": 200_000_000.0,
                    "utilizationPercent": 50.0,
                    "errorsPerSecond": 0.5,
                    "macAddress": "aa-bb-cc-dd-ee-ff",
                    "interfaceType": "6",
                    "fibreChannelPortType": "F",
                    "downReason": "linkDown"
                },
                {
                    "interfaceIndex": 2,
                    "name": "Gi0/2",
                    "adminStatus": 1,
                    "operStatus": 1
                }
            ],
            "transceivers": [
                { "interfaceIndex": 1, "interfaceName": "Gi0/1", "isPresent": true },
                { "interfaceIndex": 2, "interfaceName": "Gi0/2", "isPresent": true }
            ],
            "tables": { "ifTable": { "rows": [{ "index": "1", "ifDescr": "Gi0/1" }] } }
        }
    });
    let r1 = process_network_device_poll(
        &pool,
        Some(&ch.client),
        &evaluator,
        probe_id,
        walk1.clone(),
        now,
        None,
    )
    .await?;
    assert!(r1.interfaces_upserted >= 2);
    // Mark interface 2 as unmonitored so Walk 2 exercises UPDATE + unmonitored interface filtering!
    sqlx::query(r#"UPDATE "NetworkInterface" SET "isMonitored" = false WHERE "networkDeviceId" = $1 AND "interfaceIndex" = 2"#)
        .bind(dev1).execute(&pool).await?;
    let mut walk2 = walk1;
    walk2["snmpResponse"]["interfaces"][0]["alias"] = json!("Uplink-V2");
    let r2 = process_network_device_poll(
        &pool,
        Some(&ch.client),
        &evaluator,
        probe_id,
        walk2,
        now + ChronoDuration::seconds(30),
        None,
    )
    .await?;
    assert!(r2.interfaces_upserted >= 2);

    // SNMP traps hitting DNS cache (`localhost` -> `127.0.0.1`), exact & non-conflicting engineId, AND monitorSteps fallback (no MonitorNetworkDevice row!)
    for (eng, oid) in [
        (Some("80001f8801020304"), "1.3.6.1.6.3.1.1.5.1"),
        (Some("9999999999"), "1.3.6.1.6.3.1.1.5.3"), // non-conflicting selects dev2!
        (None, "1.3.6.1.6.3.1.1.5.4"),
    ] {
        let mut trap = json!({
            "sourceIpAddress": "127.0.0.1",
            "trapOid": oid,
            "varbinds": [{ "oid": "1.3.6.1.2.1.2.2.1.1.1", "value": "1" }],
            "receivedAt": now.to_rfc3339()
        });
        if let Some(e) = eng {
            trap["snmpEngineId"] = json!(e);
        }
        let _ = process_snmp_trap(&pool, Some(&ch.client), &evaluator, probe_id, trap).await;
    }

    // --- 2. evaluator/held: verdict cache hit + last_log_fence skip + paused IncomingRequest/IncomingEmail ---
    let web_mon = Uuid::new_v4();
    let web_steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "s-web",
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [{
                                "_type": "MonitorCriteriaInstance",
                                "value": {
                                    "id": "c-web",
                                    "name": "Web Down",
                                    "filterCondition": "All",
                                    "minAutoResolveDurationInMinutes": { "value": "5" },
                                    "filters": [
                                        { "checkOn": "Is Online", "filterType": "False" },
                                        { "checkOn": "Response Status Code", "filterType": "Equal To", "value": 500 }
                                    ],
                                    "changeMonitorStatus": true,
                                    "monitorStatusId": down_id.to_string()
                                }
                            }]
                        }
                    }
                }
            }]
        }
    });
    sqlx::query(r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps") VALUES ($1, 1, $2, 'Web6', $3, 'Website', $4, $5)"#)
        .bind(web_mon).bind(project_id).bind(format!("web6-{}", web_mon.simple())).bind(op_id).bind(&web_steps)
        .execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "MonitorProbe" ("_id", "version", "projectId", "monitorId", "probeId", "isEnabled") VALUES ($1, 1, $2, $3, $4, true)"#)
        .bind(Uuid::new_v4()).bind(project_id).bind(web_mon).bind(probe_id).execute(&pool).await?;
    core_store
        .upsert_monitor(MonitorRecord {
            id: web_mon.to_string(),
            project_id: project_id.to_string(),
            name: "Web6".to_string(),
            monitor_type: "Website".to_string(),
            current_monitor_status_id: op_id.to_string(),
            is_active: true,
            is_monitoring_off: false,
            ..MonitorRecord::default()
        })
        .await?;
    let probe_check = json!({
        "monitorId": web_mon.to_string(),
        "probeId": probe_id.to_string(),
        "monitorStepId": "s-web",
        "isOnline": false,
        "responseCode": 500,
        "monitoredAt": now.to_rfc3339()
    });
    let _ = evaluator.evaluate_probe_response(&probe_check, now).await?;
    // 2nd identical response hits both `last_log_fence` skip AND `verdict_store` previous-verdict lookup!
    let mut probe_check2 = probe_check;
    probe_check2["monitoredAt"] = json!((now + ChronoDuration::seconds(5)).to_rfc3339());
    let _ = evaluator
        .evaluate_probe_response(&probe_check2, now + ChronoDuration::seconds(5))
        .await?;

    // Disabled IncomingRequest & IncomingEmail monitors -> hits `record_not_evaluated` in held.rs!
    for (mtype, is_email) in [
        (INCOMING_REQUEST, false),
        (monitor_type::INCOMING_EMAIL, true),
    ] {
        let pm = Uuid::new_v4();
        sqlx::query(r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps", "disableActiveMonitoring") VALUES ($1, 1, $2, 'Paused', $3, $4, $5, $6, true)"#)
            .bind(pm).bind(project_id).bind(format!("p-{}", pm.simple())).bind(mtype).bind(op_id).bind(&web_steps)
            .execute(&pool).await?;
        if is_email {
            let _ = evaluator
                .evaluate_incoming_email(
                    &json!({ "monitorId": pm.to_string(), "emailSubject": "Hi" }),
                    None,
                    now,
                )
                .await;
        } else {
            let _ = evaluator
                .evaluate_incoming_request(&json!({ "monitorId": pm.to_string() }), None, now)
                .await;
        }
    }

    // --- 3. infra_scoping: MetricBaselineHourly MV fallback + all remaining resource tables + watchlist target* & glob escaping ---
    let stored_hour = to_stored_hour_of_week(iso_hour_of_week(now));
    let day_str = (now - ChronoDuration::days(7))
        .format("%Y-%m-%d")
        .to_string();
    ch.client
        .execute(&format!(
            "INSERT INTO MetricBaselineHourly
             (projectId, name, hourOfWeek, day, sampleCountState, meanState, stddevState, medianState, minObsState, maxObsState)
             SELECT '{project_id}', 'mv_only_metric', {stored_hour}, toDate('{day_str}'),
                    countState(v), avgState(v), stddevPopState(v), quantileBFloat16State(0.5)(v), minState(v), maxState(v)
             FROM (SELECT arrayJoin([10.0, 20.0, 30.0, 40.0, 50.0, 60.0]) AS v)"
        ))
        .await?;
    let mv_bl = fetch_metric_anomaly_baseline(
        &ch.client,
        project_id,
        "mv_only_metric",
        &[
            format!("projectId = '{project_id}'"),
            "name = 'mv_only_metric'".to_string(),
        ],
        14,
        now,
    )
    .await;
    assert!(mv_bl.is_some());

    let fake_rid = Uuid::new_v4().to_string();
    for mtype in [
        monitor_type::DOCKER,
        monitor_type::PODMAN,
        monitor_type::DOCKER_SWARM,
        monitor_type::PROXMOX,
        monitor_type::OPENSTACK,
        monitor_type::VMWARE,
        monitor_type::XCP_NG,
        monitor_type::CEPH,
        monitor_type::IOT_DEVICE,
    ] {
        let _ = resolve_infra_scope(
            &pool,
            project_id,
            mtype,
            Some(&obj(json!({ "resourceId": fake_rid }))),
            None,
        )
        .await;
    }

    let wl_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "SecurityWatchlist" ("_id", "version", "projectId", "name", "entityType", "source") VALUES ($1, 1, $2, 'GlobWL', 'IP', 'Manual')"#)
        .bind(wl_id).bind(project_id).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "SecurityWatchlistItem" ("_id", "version", "projectId", "securityWatchlistId", "value") VALUES ($1, 1, $2, $3, 'a\\b%c_d*e?f')"#)
        .bind(Uuid::new_v4()).bind(project_id).bind(wl_id).execute(&pool).await?;
    let gwl = compile_security_watchlist_clauses(
        &pool,
        project_id,
        Some(&json!([
            { "field": "targetUser", "watchlist": "GlobWL" },
            { "field": "targetHost", "watchlist": "GlobWL" },
            { "field": "targetIp", "watchlist": "GlobWL" }
        ])),
    )
    .await;
    assert_eq!(gwl.len(), 3);

    // --- 4. PromQL ceil/floor/round/sqrt on live CH data ---
    let pt_ndjson = serialize_metric_points_ndjson(&[
        MonitorMetricPoint {
            project_id,
            primary_entity_id: nd_mon,
            primary_entity_type: "Monitor",
            name: "pql_fn_metric".to_string(),
            point_type: "Gauge",
            time: now - ChronoDuration::minutes(4),
            value: 9.4,
            attributes: BTreeMap::from([("env".to_string(), "prod".to_string())]),
            monitor_step_id: None,
            retention_days: 7,
        },
        MonitorMetricPoint {
            project_id,
            primary_entity_id: nd_mon,
            primary_entity_type: "Monitor",
            name: "pql_fn_metric".to_string(),
            point_type: "Gauge",
            time: now - ChronoDuration::minutes(2),
            value: 16.6,
            attributes: BTreeMap::from([("env".to_string(), "prod".to_string())]),
            monitor_step_id: None,
            retention_days: 7,
        },
    ]);
    ch.client
        .insert_json_each_row_bytes(METRIC_TABLE, pt_ndjson.as_bytes())
        .await?;
    for (expr, expected) in [
        ("abs(pql_fn_metric)", 16.6),
        ("ceil(pql_fn_metric)", 17.0),
        ("floor(pql_fn_metric)", 16.0),
        ("round(pql_fn_metric)", 17.0),
        ("sqrt(pql_fn_metric)", 16.6_f64.sqrt()),
    ] {
        let r = evaluate_promql_query(
            &ch.client,
            project_id,
            expr,
            now - ChronoDuration::minutes(10),
            now,
            &[],
        )
        .await?;
        assert!(!r.series.is_empty(), "{expr}");
        let last_val = r.series[0].points.last().map(|p| p.value).unwrap_or(0.0);
        assert!(
            (last_val - expected).abs() < 1e-6,
            "{expr}: got {last_val}, expected {expected}"
        );
    }
    assert!(evaluate_promql_query(
        &ch.client,
        project_id,
        "foo{bar",
        now - ChronoDuration::minutes(5),
        now,
        &[]
    )
    .await
    .is_err());

    // --- 5. PgProbeStore extras + ProbeBehindExecutor + syslog_device_matcher + relay syslog + IPv6 flows ---
    let probe_store = PgProbeStore::new(pool.clone(), service, "covm6-secret", None)
        .with_cache(local_cache.clone())
        .with_auth_cache(ProbeAuthCache::new(Some(local_cache.clone())))
        .with_pending_work_hints(ProbePendingWorkHints::new(Some(local_cache.clone())));
    assert!(probe_store.has_probe_with_id(&probe_id.to_string()).await?);
    assert!(!probe_store.has_probe_with_id("not-a-uuid").await?);
    let _ = probe_store.secret_cache();
    assert!(probe_store.auth_cache().is_some());
    let _ = probe_store
        .claim_monitors_for_request(&probe_id.to_string(), 10, None, &json!({}))
        .await?;

    let ps_eval = Arc::new(ProbeStatusMonitorEvaluator::new(
        pool.clone(),
        evaluator.clone(),
    ));
    let behind = Arc::new(ProbeBehindExecutor::new(pool.clone(), ps_eval));
    let mut reg = DomainExecutorRegistry::new(behind.clone());
    register_probe_behind_executor(&mut reg, behind);

    // Relay syslog attribution + find_syslog_device_in_project + IPv6 flows
    let _ = find_syslog_device_in_project(
        &pool,
        project_id,
        &SyslogDeviceIdentity {
            hostname: Some("SwPrimary".to_string()),
            ip_address: None,
            mac_address: None,
            serial_number: None,
            managed_device: false,
        },
        Some("SwPrimary"),
    )
    .await;
    let relay_logs = build_probe_syslog_logs(
        &pool,
        probe_id,
        Some(project_id),
        &[json!({
            "sourceIpAddress": "127.0.0.1",
            "facility": 16,
            "severity": 4,
            "hostname": "SwSecondary",
            "message": "link flapped",
            "raw": "<132>1 2026-06-15T12:00:00Z SwSecondary kernel - - - link flapped",
            "receivedAt": now.to_rfc3339()
        })],
        now,
    )
    .await;
    assert!(!relay_logs.is_empty());
    let v6_flows = build_network_flow_v1_rows(
        &pool,
        probe_id,
        Some(project_id),
        &[json!({
            "exporterIpAddress": "127.0.0.1",
            "sourceIpAddress": "::1",
            "destinationIpAddress": "fd00::1",
            "flowStartAt": now.to_rfc3339(),
            "octets": 512
        })],
        None,
        now,
        false,
    )
    .await;
    assert_eq!(v6_flows.len(), 1);

    // --- 6. TelemetryMonitorEvaluator: LLM minimal SpanItemV3 fallback + deferred ReceivingCoverage ---
    let llm_mon = Uuid::new_v4();
    let llm_steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "s-llm",
                    "llmMonitor": {
                        "rollingTime": 5,
                        "models": ["gpt-4"],
                        "callKinds": ["chat"]
                    },
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [{
                                "_type": "MonitorCriteriaInstance",
                                "value": {
                                    "id": "c-llm",
                                    "name": "LLM Low",
                                    "filterCondition": "All",
                                    "filters": [{ "checkOn": "LLM Call Count", "filterType": "Less Than", "value": 10 }]
                                }
                            }]
                        }
                    }
                }
            }]
        }
    });
    sqlx::query(r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps") VALUES ($1, 1, $2, 'Llm6', $3, $4, $5, $6)"#)
        .bind(llm_mon).bind(project_id).bind(format!("llm6-{}", llm_mon.simple()))
        .bind(monitor_type::LLM).bind(op_id).bind(&llm_steps)
        .execute(&pool).await?;
    core_store
        .upsert_monitor(MonitorRecord {
            id: llm_mon.to_string(),
            project_id: project_id.to_string(),
            name: "Llm6".to_string(),
            monitor_type: monitor_type::LLM.to_string(),
            current_monitor_status_id: op_id.to_string(),
            is_active: true,
            is_monitoring_off: false,
            ..MonitorRecord::default()
        })
        .await?;

    let tel_eval = TelemetryMonitorEvaluator::new(pool.clone(), ch.client.clone(), evaluator);
    let _ = tel_eval.evaluate_monitor(llm_mon, now).await;

    // CriteriaInEffect::load_for_monitor with open incident linked via IncidentMonitor
    let cie_inc_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "createdCriteriaId", "seriesFingerprint", "incidentNumber", "createdAt", "updatedAt") VALUES ($1, 1, $2, 'CIE', $3, $4, $5, 'c-cie', 'fp-cie', 1, NOW(), NOW())"#)
        .bind(cie_inc_id).bind(project_id).bind(format!("cie-{}", cie_inc_id.simple()))
        .bind(inc_open).bind(inc_sev).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
        .bind(cie_inc_id)
        .bind(nd_mon)
        .execute(&pool)
        .await?;
    let loaded_cie =
        CriteriaInEffect::load_for_monitor(&pool, project_id, nd_mon, Some(down_id.to_string()))
            .await?;
    assert!(loaded_cie.is_in_effect_for_series(
        &obj(json!({ "id": "c-cie", "createIncidents": true, "incidents": [{ "title": "CIE" }] })),
        Some("fp-cie")
    ));

    // --- 7. Precision tail: standalone minimal CH (unknown-column fallbacks + Exceptions + Metrics baseline legend + deferred ReceivingCoverage + superseded probe response + verdict change + disconnected Valkey stores) ---
    if let Ok(ch_url) = std::env::var("OU_TEST_CLICKHOUSE_URL") {
        if !ch_url.trim().is_empty() {
            // In the database every server has: a test server may have no `oneuptime`.
            let mut admin_cfg = ClickHouseConfig::new(ch_url.clone());
            admin_cfg.database = "default".to_string();
            let admin = ClickHouseClient::new(admin_cfg)?;
            let min_db = format!("ou_cov_min_{}", Uuid::new_v4().simple());
            admin
                .execute(&format!("CREATE DATABASE IF NOT EXISTS {min_db}"))
                .await?;
            let mut min_cfg = ClickHouseConfig::new(ch_url);
            min_cfg.database = min_db.clone();
            let min_ch = ClickHouseClient::new(min_cfg)?;
            for ddl in [
                "CREATE TABLE MetricItemV3 (
                    _id String, createdAt DateTime, projectId String, serviceId String,
                    primaryEntityId String, primaryEntityType String, name String,
                    metricPointType String, time DateTime64(9), value Float64,
                    attributes Map(String, String), retentionDate DateTime
                ) ENGINE = MergeTree() ORDER BY (projectId, name, time)",
                "CREATE TABLE SpanItemV3 (
                    _id String, createdAt DateTime, projectId String, serviceId String,
                    startTime DateTime64(9), durationUnixNano UInt64, statusCode UInt8,
                    name String, kind String, attributes Map(String, String),
                    retentionDate DateTime
                ) ENGINE = MergeTree() ORDER BY (projectId, startTime)",
                "CREATE TABLE ExceptionItemV3 (
                    _id String, createdAt DateTime, projectId String, serviceId String,
                    time DateTime64(9), fingerprint String, exceptionType String,
                    message String, attributes Map(String, String), retentionDate DateTime
                ) ENGINE = MergeTree() ORDER BY (projectId, time)",
                "CREATE TABLE MonitorLogV4 (
                    _id String, createdAt DateTime, projectId String, monitorId String,
                    time DateTime64(9), logBody String, retentionDate DateTime
                ) ENGINE = MergeTree() ORDER BY (projectId, monitorId, time)",
            ] {
                min_ch.execute(ddl).await?;
            }
            // Seed earlier-day + current metric points so baseline + P50/P75/P90 + legend conversion run
            let mut m_ndjson = String::new();
            for d in 0..=6 {
                let ts = if d == 0 {
                    now - ChronoDuration::minutes(2)
                } else {
                    now - ChronoDuration::days(d)
                };
                m_ndjson.push_str(&serialize_metric_points_ndjson(&[MonitorMetricPoint {
                    project_id,
                    primary_entity_id: nd_mon,
                    primary_entity_type: "Monitor",
                    name: "heap_bytes".to_string(),
                    point_type: "Gauge",
                    time: ts,
                    value: 1_048_576.0 * (d as f64 + 1.0),
                    attributes: BTreeMap::from([("host".to_string(), "h1".to_string())]),
                    monitor_step_id: None,
                    retention_days: 30,
                }]));
            }
            min_ch
                .insert_json_each_row_bytes(METRIC_TABLE, m_ndjson.as_bytes())
                .await?;
            let ex_row = json!({
                "_id": Uuid::now_v7().to_string(),
                "createdAt": now.format("%Y-%m-%d %H:%M:%S").to_string(),
                "projectId": project_id.to_string(),
                "serviceId": "",
                "time": (now - ChronoDuration::minutes(1)).format("%Y-%m-%d %H:%M:%S%.9f").to_string(),
                "fingerprint": "fp-ex-1",
                "exceptionType": "TypeError",
                "message": "boom",
                "attributes": { "app.installation.id": "inst-1" },
                "retentionDate": (now + ChronoDuration::days(7)).format("%Y-%m-%d %H:%M:%S").to_string()
            });
            min_ch
                .insert_json_each_row_bytes("ExceptionItemV3", format!("{ex_row}\n").as_bytes())
                .await?;

            let min_tel =
                TelemetryMonitorEvaluator::new(pool.clone(), min_ch, tel_eval.evaluator().clone());
            // (a) LLM monitor against minimal SpanItemV3 -> hits unknown-column fallback!
            let _ = min_tel.evaluate_monitor(llm_mon, now).await;

            // (b) Metrics monitor with P50/P75/P90 + groupBy + legend "MB" + anomaly baseline
            for agg in ["P50", "P75", "P90"] {
                let m_id = Uuid::new_v4();
                let m_steps = json!({
                    "_type": "MonitorSteps",
                    "value": {
                        "monitorStepsInstanceArray": [{
                            "_type": "MonitorStep",
                            "value": {
                                "id": "s-met",
                                "metricMonitor": {
                                    "rollingTime": 5,
                                    "metricViewConfig": {
                                        "queryConfigs": [{
                                            "metricAliasData": { "metricVariable": "a", "legend": "Heap (MB)", "legendUnit": "MB" },
                                            "metricQueryData": {
                                                "filterData": { "metricName": "heap_bytes", "aggegationType": agg },
                                                "groupBy": { "host": true }
                                            }
                                        }]
                                    }
                                },
                                "monitorCriteria": {
                                    "_type": "MonitorCriteria",
                                    "value": {
                                        "monitorCriteriaInstanceArray": [{
                                            "_type": "MonitorCriteriaInstance",
                                            "value": {
                                                "id": "c-met",
                                                "name": "Met Anomaly",
                                                "filterCondition": "All",
                                                "filters": [{
                                                    "checkOn": "Metric Value",
                                                    "filterType": "Greater Than",
                                                    "value": 1,
                                                    "metricMonitorOptions": { "metricAlias": "a", "metricAggregationType": "Avg" }
                                                }]
                                            }
                                        }]
                                    }
                                }
                            }
                        }]
                    }
                });
                sqlx::query(r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps") VALUES ($1, 1, $2, 'MetMin', $3, $4, $5, $6)"#)
                    .bind(m_id).bind(project_id).bind(format!("mm-{}", m_id.simple()))
                    .bind(monitor_type::METRICS).bind(op_id).bind(&m_steps).execute(&pool).await?;
                let _ = min_tel.evaluate_monitor(m_id, now).await;
            }

            // (c) Exceptions monitor with exceptionTypes + installsWithExceptions + empty steps monitor
            let ex_mon = Uuid::new_v4();
            let ex_steps = json!({
                "_type": "MonitorSteps",
                "value": {
                    "monitorStepsInstanceArray": [{
                        "_type": "MonitorStep",
                        "value": {
                            "id": "s-ex",
                            "exceptionMonitor": {
                                "rollingTime": 5,
                                "exceptionTypes": ["TypeError"]
                            },
                            "monitorCriteria": {
                                "_type": "MonitorCriteria",
                                "value": {
                                    "monitorCriteriaInstanceArray": [{
                                        "_type": "MonitorCriteriaInstance",
                                        "value": {
                                            "id": "c-ex",
                                            "name": "Ex High",
                                            "filterCondition": "All",
                                            "filters": [{ "checkOn": "Affected Users Count", "filterType": "Greater Than", "value": 0 }]
                                        }
                                    }]
                                }
                            }
                        }
                    }]
                }
            });
            sqlx::query(r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps") VALUES ($1, 1, $2, 'ExMin', $3, $4, $5, $6)"#)
                .bind(ex_mon).bind(project_id).bind(format!("exm-{}", ex_mon.simple()))
                .bind(monitor_type::EXCEPTIONS).bind(op_id).bind(&ex_steps).execute(&pool).await?;
            let _ = min_tel.evaluate_monitor(ex_mon, now).await;

            // (d) Empty-steps telemetry monitor -> telemetry_monitor.rs:290-294
            let empty_mon = Uuid::new_v4();
            sqlx::query(r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps") VALUES ($1, 1, $2, 'EmptyTel', $3, $4, $5, '{}')"#)
                .bind(empty_mon).bind(project_id).bind(format!("et-{}", empty_mon.simple()))
                .bind(monitor_type::LOGS).bind(op_id).execute(&pool).await?;
            let _ = min_tel.evaluate_monitor(empty_mon, now).await;

            // (e) Deferred evaluation via InstanceReceivingPeriod recent gap -> telemetry_monitor.rs:307-330
            sqlx::query(r#"INSERT INTO "InstanceReceivingPeriod" ("_id", "version", "startedAt", "lastReceivingAt") VALUES ($1, 1, $2, $3)"#)
                .bind(Uuid::new_v4())
                .bind(now - ChronoDuration::hours(2))
                .bind(now - ChronoDuration::minutes(3))
                .execute(&pool)
                .await?;
            sqlx::query(r#"INSERT INTO "InstanceReceivingPeriod" ("_id", "version", "startedAt", "lastReceivingAt") VALUES ($1, 1, $2, $3)"#)
                .bind(Uuid::new_v4())
                .bind(now - ChronoDuration::seconds(30))
                .bind(now)
                .execute(&pool)
                .await?;
            if let Some(cov) = min_tel.evaluator().receiving_coverage() {
                cov.clear_cache();
            }
            let _ = min_tel.evaluate_monitor(ex_mon, now).await;

            let _ = admin
                .execute(&format!("DROP DATABASE IF EXISTS {min_db}"))
                .await;
        }
    }

    // --- 8. Evaluator verdict change + superseded timestamp + ping packetLoss + ProbeUpdateEffects::on_delete_success ---
    let eval_ref = tel_eval.evaluator();
    // Superseded older timestamp on web_mon -> evaluator/mod.rs:1032-1043
    let _ = eval_ref
        .evaluate_probe_response(
            &json!({
                "monitorId": web_mon.to_string(),
                "probeId": probe_id.to_string(),
                "monitorStepId": "s-web",
                "isOnline": true,
                "responseCode": 200,
                "monitoredAt": (now - ChronoDuration::minutes(5)).to_rfc3339()
            }),
            now + ChronoDuration::seconds(10),
        )
        .await;
    // Newer CHANGED verdict -> evaluator/held.rs:188-207
    let _ = eval_ref
        .evaluate_probe_response(
            &json!({
                "monitorId": web_mon.to_string(),
                "probeId": probe_id.to_string(),
                "monitorStepId": "s-web",
                "isOnline": true,
                "responseCode": 200,
                "pingResponse": { "isReachable": false, "packetLossPercent": 100.0 },
                "monitoredAt": (now + ChronoDuration::seconds(30)).to_rfc3339()
            }),
            now + ChronoDuration::seconds(30),
        )
        .await;

    // --- 9. Pure precision checks: per_series seriesBreakdown & groupBreakdown, js_expression regex/truthy, evidence_redaction doubled bracket, history swap/disk, disconnected Valkey ---
    let monday_noon = Utc
        .with_ymd_and_hms(2026, 6, 15, 12, 0, 0)
        .single()
        .ok_or("ts")?;
    let inactive_step = obj(json!({
        "id": "s-in",
        "monitorCriteria": {
            "_type": "MonitorCriteria",
            "value": {
                "monitorCriteriaInstanceArray": [{
                    "_type": "MonitorCriteriaInstance",
                    "value": {
                        "id": "c-in",
                        "name": "Night",
                        "activeHoursTimezone": "UTC",
                        "activeHours": { "restrictionType": "Daily", "dayRestrictionTimes": { "startTime": "22:00", "endTime": "23:00" } },
                        "filters": [{ "checkOn": "Metric Value", "filterType": "Greater Than", "value": 1 }]
                    }
                }]
            }
        }
    }));
    let empty_steps = json!({});
    let ctx_sb = AsyncJudgeContext {
        monitor: JudgedMonitor {
            monitor_type: monitor_type::METRICS,
            now: monday_noon,
        },
        project_id,
        monitor_id: nd_mon,
        probe_id: None,
        monitoring_interval: None,
        monitor_steps: &empty_steps,
        keep_response_content: true,
        series_reader: None,
        criteria_in_effect: Some(&loaded_cie),
        receiving_coverage: None,
    };
    let _ = judge_step_async(
        &ctx_sb,
        &inactive_step,
        &json!({ "seriesBreakdown": [{ "fingerprint": "fp1", "labels": { "host": "h1" }, "aggregatedResults": [{ "alias": "a", "data": [{ "value": 10.0 }] }] }] }),
    )
    .await?;
    let ctx_gb = AsyncJudgeContext {
        monitor: JudgedMonitor {
            monitor_type: monitor_type::LOGS,
            now: monday_noon,
        },
        ..ctx_sb
    };
    let _ = judge_step_async(
        &ctx_gb,
        &inactive_step,
        &json!({ "groupBreakdown": [{ "fingerprint": "fp1", "labels": { "svc": "api" }, "logCount": 10 }] }),
    )
    .await?;

    // js_expression regex fragment escaping & bare truthy/falsy values & missing placeholders
    let rx_check = json!({
        "responseCode": 200,
        "responseHeaders": { "x-rx": "a/b]c\nd\re\0f" }
    });
    for expr in [
        r#"/{{responseHeaders.x-rx}}/.source.length > 0"#,
        r#"/[{{responseHeaders.x-rx}}]/.source.length > 0"#,
        r#"/{{missingPath}}/.source.length > 0"#,
        r#""{{missingPath}}".length > 0"#,
        "42",
        "0",
        r#""nonempty""#,
        r#""""#,
        "null",
        "[1, 2]",
        "({ a: 1 })",
    ] {
        let _ = evaluate_javascript_expression("API", &rx_check, expr, true).await;
    }

    // evidence_redaction doubled `[REDACTED]]` + Number + _type/value + plain scheme
    let _ = hide_secret_values(
        &json!({
            "dbl": "[secretval123]]",
            "n": 99.5,
            "typed": { "_type": "Text", "value": "secretval123" },
            "url": "https://example.com/a"
        }),
        &["secretval123".to_string()],
    );
    for co in ["Swap Usage (in %)", "Disk Usage (in %)"] {
        assert!(metric_name_for_filter(&obj(json!({ "checkOn": co }))).is_some());
    }
    let effects = ProbeUpdateEffects::new(ProbeAuthCache::default());
    effects.on_delete_success(&probe_id.to_string()).await;

    // metric_formula unexpected char & grouped output
    assert!(evaluate_metric_formula("@", &[]).is_err());
    let g_series = vec![NamedMetricSeries {
        alias: "a".to_string(),
        is_grouped: true,
        points: vec![MetricPoint {
            timestamp: now.to_rfc3339(),
            value: 5.0,
            attributes: BTreeMap::from([("k".to_string(), "v".to_string())]),
        }],
    }];
    assert!(!evaluate_metric_formula("$a * 2", &g_series)?.is_empty());

    // Disconnected Valkey client branches on all 3 incoming_request_stores
    let disc_cfg = fred::prelude::Config::from_url("redis://127.0.0.1:1")?;
    let disc_client = fred::clients::Client::new(disc_cfg, None, None, None);
    let d_recv = IncomingRequestReceivedAtStore::valkey(disc_client.clone());
    let d_latest = IncomingRequestLatestPayloadStore::valkey(disc_client.clone());
    let d_pend = IncomingRequestPendingStore::valkey(
        disc_client,
        PendingRequestLimits {
            max_requests: 5,
            max_bytes: 1024,
        },
    );
    d_recv.advance_if_tracked("k", now).await;
    assert!(!d_recv.is_tracked("k").await);
    let _ = d_recv.track(Some("k"), now).await;
    let _ = d_recv.track_batch(&[(Some("k".to_string()), now)]).await;
    let _ = d_recv.get_keeping_since(now).await;
    let _ = d_latest.store("k", "id1", &json!({})).await;
    let _ = d_latest.get_latest("k").await;
    let _ = d_latest.clear_if_unchanged("k", "id1").await;
    let _ = d_pend.push("k", "id1", &json!({}), None).await;
    let _ = d_pend.peek_oldest("h").await;
    let _ = d_pend.peek_newest("h").await;
    let _ = d_pend.get_skipped("h").await;
    let _ = d_pend.remove("h", "id1").await;
    let _ = d_pend.remove_through("h", "id1").await;
    let _ = d_pend.count_failure("h", "id1").await;
    let _ = d_pend.has_pending("h").await;

    // --- 10. Final crisp public-API tail checks: schedule Dec wrap, active_hours dayRestrictionTimes,
    //         criteria PQ/revoked/ESP, monitor_log Debug + non-object + persist_server_monitor_response,
    //         probe_store hints + cached auth, incoming_secrets cap, IPv6 unspecified/multicast flows ---
    let dec15 = Utc
        .with_ymd_and_hms(2026, 12, 15, 12, 0, 0)
        .single()
        .ok_or("dec")?;
    assert!(next_execution("0 0 1 1 *", dec15).is_some());
    assert!(next_execution("1-10/2 * * * *", dec15).is_some());
    let _ = is_criteria_active(
        &obj(
            json!({ "activeHours": { "dayRestrictionTimes": { "startTime": "09:00", "endTime": "17:00" } } }),
        ),
        monday_noon,
    );
    let _ = judge_certificate_filter(
        &json!({ "sslResponse": { "supportsPostQuantumKeyExchange": false, "isRevoked": true, "revokedAt": "2026-06-15T00:00:00Z" } }),
        &obj(json!({ "checkOn": "Supports Post-Quantum Key Exchange", "filterType": "False" })),
        now,
    );
    let _ = judge_certificate_filter(
        &json!({ "sslResponse": { "isRevoked": true, "revokedAt": "2026-06-15T00:00:00Z" } }),
        &obj(json!({ "checkOn": "Is Revoked Certificate", "filterType": "True" })),
        now,
    );
    let _ = judge_certificate_filter(
        &json!({ "sslResponse": { "isRevoked": false } }),
        &obj(json!({ "checkOn": "Is Revoked Certificate", "filterType": "False" })),
        now,
    );
    let esp_step = obj(json!({
        "id": "s-esp",
        "monitorCriteria": {
            "_type": "MonitorCriteria",
            "value": {
                "monitorCriteriaInstanceArray": [{
                    "_type": "MonitorCriteriaInstance",
                    "value": {
                        "id": "c-esp",
                        "name": "ESP Down",
                        "filters": [{ "checkOn": "Is Online", "filterType": "False" }]
                    }
                }]
            }
        }
    }));
    let _ = judge_step(
        JudgedMonitor {
            monitor_type: monitor_type::EXTERNAL_STATUS_PAGE,
            now,
        },
        &esp_step,
        &json!({ "isOnline": false, "probeName": "US-West", "externalStatusPageResponse": { "provider": "Statuspage", "overallStatus": "major" } }),
    );
    let log_writer = ClickHouseMonitorLogWriter::new(ch.client.clone());
    let fence = ProbeLastLogWriteFence::new(
        local_cache.clone(),
        local_cache.clone(),
        Duration::from_secs(30),
    );
    let _ = format!("{log_writer:?} {fence:?}");
    let non_obj_rec = MonitorLogRecord {
        project_id,
        monitor_id: web_mon,
        evaluated_at: now,
        keep_response_content: true,
        retention_days: 7,
        check_payload: json!("plain-string-check"),
        monitor_summary: json!({}),
        evaluation_details: json!({}),
        evaluation_summary: None,
        monitor_type: Some("Website".to_string()),
        configured_destination: None,
        is_not_evaluated: false,
    };
    assert!(non_obj_rec.to_clickhouse_row().is_object());
    persist_server_monitor_response(&pool, web_mon, &json!({ "hostname": "srv6" }), now).await?;
    assert!(probe_store.pending_work_hints().is_some());
    let _ = SecretGate::new(pool.clone(), KeySecrets::new("covm6", None), None)
        .with_signing_values_kept(1, Duration::from_secs(60));
    let _ = build_network_flow_v1_rows(
        &pool,
        probe_id,
        Some(project_id),
        &[json!({
            "exporterIpAddress": "127.0.0.1",
            "sourceIpAddress": "::",
            "destinationIpAddress": "ff02::1",
            "flowStartAt": now.to_rfc3339(),
            "octets": 128
        })],
        None,
        now,
        false,
    )
    .await;

    Ok(())
}
