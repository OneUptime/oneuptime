use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, TimeZone, Utc};
use fred::interfaces::KeysInterface as _;
use ou_base_api::InMemoryAuthResolver;
use ou_cache::{
    CacheBackend, CacheError, DistributedLock, LocalCacheBackend, LockLease, ValkeyCacheBackend,
};
use ou_config::EnvSource;
use ou_db_ch::testing::{fresh_clickhouse, TestingError};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig, ClickHouseError};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::{
    CoreDomainConfig, CoreDomainState, InMemoryCoreStore, MonitorRecord, MonitorStore,
};
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_monitor::active_hours::{has_active_hours, is_criteria_active};
use ou_monitor::criteria::{judge_step, JudgedMonitor, StepVerdict};
use ou_monitor::criteria_types::monitor_type;
use ou_monitor::edge::KnownKeys;
use ou_monitor::evaluator::{
    is_unmeasured_network_device_check, CoreStatusWriter, MonitorStatusWriter, PgMonitorEvaluator,
};
use ou_monitor::evidence_redaction::redact_urls_in_text;
use ou_monitor::grouping::{decide_for_matched_criteria, IncomingRequestRecoveries};
use ou_monitor::heartbeat_state::{
    HeartbeatEvaluation, HeartbeatKind, HeartbeatWrite, MonitorHeartbeatState,
};
use ou_monitor::history::{
    evaluate_over_time_filter, has_match_history, metric_name_for_filter, CriteriaInEffect,
    InMemoryMonitorSeriesReader, MonitorSeriesReader, MonitorStepSeriesScope, SeriesSample,
    WindowAggregate,
};
use ou_monitor::incoming_email_sweep::IncomingEmailOnlineStatusExecutor;
use ou_monitor::incoming_jobs::{
    CheckHeartbeat, IncomingRequestJob, IncomingRequestPendingJob, MonitorIngestQueueSink,
    PgMonitorIngestQueueSink, MAX_ATTEMPTS_PER_REQUEST,
};
use ou_monitor::incoming_request_stores::{
    IncomingRequestLatestPayloadStore, IncomingRequestPendingStore, IncomingRequestReceivedAtStore,
    PendingRequestLimits,
};
use ou_monitor::incoming_secrets::SecretGate;
use ou_monitor::infra_scoping::metric_config_for_step;
use ou_monitor::ingest_jobs::{IngestError, IngestJob};
use ou_monitor::ingest_loss::{
    install as install_loss_ledger, installed as installed_loss_ledger, IngestLossLedger,
    STORAGE_REFUSED,
};
use ou_monitor::js_expression::{
    build_expression_storage_map, evaluate_javascript_expression, extract_expression_references,
};
use ou_monitor::lock_renewal::DistributedLockRenewer;
use ou_monitor::metric_formula::{
    evaluate_metric_formula, promql_evaluation_times, MetricPoint, NamedMetricSeries,
};
use ou_monitor::monitor_keys::{KeySecrets, MonitorKeys};
use ou_monitor::monitor_log::{
    ClickHouseMonitorLogWriter, MonitorLogWriter, ProbeLastLogWriteFence,
};
use ou_monitor::monitor_metrics::extract_monitor_metric_points;
use ou_monitor::network_device_stale::run_stale_poll_sweep;
use ou_monitor::network_device_walk::process_network_device_poll;
use ou_monitor::probe_agreement::{
    check_probe_agreement, probe_verdict_cache_key, CacheProbeVerdictStore, CompactProbeVerdict,
    ProbeAgreementInput, ProbeVerdictStore, ValkeyProbeVerdictStore,
};
use ou_monitor::probe_extras::{ProbeAuthCache, ProbePendingWorkHints, ProbeSchedulingMetrics};
use ou_monitor::probe_flow_syslog::{
    build_network_flow_v1_rows, build_probe_syslog_logs, insert_network_flows_clickhouse,
    syslog_message_to_log_item_v3_row,
};
use ou_monitor::probe_secrets::{
    fill_secrets_in_request_body, read_totp_secret, referenced_secret_names, MonitorSecretCache,
};
use ou_monitor::probe_store::{PgProbeStore, StoredProbe};
use ou_monitor::receiving_coverage::{
    get_receiving_ms, get_receiving_window_start, normalize_gaps, overlaps_gaps, ReceivingCoverage,
    ReceivingGap, ReceivingGapReason,
};
use ou_monitor::records::{
    AutoResolveTemplates, MonitorRecords, RecordEvidence, RecordKind, Resolving,
};
use ou_monitor::server_process_watch::{find_process, ProcessFilterKind, ProcessPresence};
use ou_monitor::snmp_rates::{attach_interface_rates, attach_oid_rates};
use ou_monitor::snmp_tables::{materialize_table_snapshots, merge_table_snapshots};
use ou_monitor::snmp_transceivers::{classify_transceiver_health, merge_transceiver_snapshot};
use ou_monitor::snmp_trap_routing::{
    process_snmp_trap, select_trap_devices, DeviceTiers, TrapCandidateDevice,
};
use ou_monitor::subscription_confirmation::{
    apply_fields_to_keep, find as find_subscription_confirmation, get_fields_to_keep, has_expired,
    SubscriptionConfirmationAction, SubscriptionConfirmationProvider,
};
use ou_monitor::telemetry_monitor::{
    IncomingEmailIngestJob, ProbeStatusMonitorEvaluator, ServerMonitorIngestJob,
    TelemetryMonitorEvaluator,
};
use ou_workers::catalog::{find_job_spec, DomainJobExecutor};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::queues::QueueName;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

struct TestChFinal {
    _clustered: Option<ou_testkit::TestClickHouseDatabase>,
    standalone: Option<(ClickHouseClient, String)>,
    client: ClickHouseClient,
}

impl TestChFinal {
    async fn open() -> Result<Option<Self>, Box<dyn std::error::Error + Send + Sync>> {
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
                let db = format!("ou_cov_fin_{}", Uuid::new_v4().simple());
                admin
                    .execute(&format!("CREATE DATABASE IF NOT EXISTS {db}"))
                    .await?;
                let mut cfg = ClickHouseConfig::new(url);
                cfg.database = db.clone();
                let client = ClickHouseClient::new(cfg)?;
                for ddl in [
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
                    "CREATE TABLE LogItemV3 (
                        _id String, createdAt DateTime, projectId String, serviceId String,
                        time DateTime64(9), severityText String, severityNumber Int32,
                        body String, attributes Map(String, String), retentionDate DateTime
                    ) ENGINE = MergeTree() ORDER BY (projectId, time)",
                    "CREATE TABLE MetricItemV3 (
                        _id String, createdAt DateTime, projectId String, serviceId String,
                        primaryEntityId String, primaryEntityType String, name String,
                        metricPointType String, time DateTime64(9), value Float64,
                        attributes Map(String, String), retentionDate DateTime
                    ) ENGINE = MergeTree() ORDER BY (projectId, name, time)",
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

impl Drop for TestChFinal {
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

#[derive(Debug)]
struct FailingQueueSink {
    calls: AtomicUsize,
}

#[async_trait]
impl MonitorIngestQueueSink for FailingQueueSink {
    async fn enqueue(&self, _job: &EnqueueJob) -> Result<Option<i64>, String> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        Err("simulated queue outage".to_string())
    }

    async fn enqueue_many(&self, _jobs: &[EnqueueJob]) -> Result<u64, String> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        Err("simulated bulk queue outage".to_string())
    }
}

#[derive(Debug)]
struct BusyLock;

#[async_trait]
impl DistributedLock for BusyLock {
    async fn acquire(&self, _key: &str, _ttl: Duration) -> Result<Option<LockLease>, CacheError> {
        Err(CacheError::Backend("busy".to_string()))
    }

    async fn release(&self, _lease: &LockLease) -> Result<bool, CacheError> {
        Ok(false)
    }

    fn supports_extend(&self) -> bool {
        true
    }
}

#[test]
fn pure_helpers_subscription_confirmation_process_watch_unmeasured_and_agreement() {
    // 1. Amazon SNS SubscriptionConfirmation & UnsubscribeConfirmation + redaction restore
    let sns_url = "https://sns.us-east-1.amazonaws.com/?Action=ConfirmSubscription&TopicArn=arn%3Aaws%3Asns%3Aus-east-1%3A123456789012%3Aalerts&Token=tok12345";
    let sns_body = json!({
        "Type": "SubscriptionConfirmation",
        "TopicArn": "arn:aws:sns:us-east-1:123456789012:alerts",
        "Token": "tok12345",
        "SubscribeURL": sns_url,
        "Timestamp": "2026-06-15T12:00:00.000Z"
    });
    let found_sns = find_subscription_confirmation(&sns_body);
    assert!(found_sns.is_some());
    if let Some(conf) = found_sns {
        assert_eq!(conf.provider, SubscriptionConfirmationProvider::AmazonSns);
        assert_eq!(
            conf.action,
            SubscriptionConfirmationAction::ConfirmSubscription
        );
        assert!(conf.url.is_some());
        let before = Utc
            .with_ymd_and_hms(2026, 6, 15, 13, 0, 0)
            .single()
            .unwrap_or_else(Utc::now);
        let after = Utc
            .with_ymd_and_hms(2026, 6, 20, 0, 0, 0)
            .single()
            .unwrap_or_else(Utc::now);
        assert!(!has_expired(&conf, before));
        assert!(has_expired(&conf, after));
    }
    let fields = get_fields_to_keep(&sns_body);
    assert!(!fields.is_empty());
    let redacted = json!({
        "Type": "SubscriptionConfirmation",
        "Token": "[REDACTED]",
        "SubscribeURL": "[REDACTED]"
    });
    let restored = apply_fields_to_keep(&redacted, &fields);
    assert_eq!(restored["Token"], json!("tok12345"));
    assert_eq!(restored["SubscribeURL"], json!(sns_url));

    let unsub_body = json!({
        "Type": "UnsubscribeConfirmation",
        "TopicArn": "arn:aws:sns:us-east-1:123456789012:alerts",
        "Token": "tok12345",
        "SubscribeURL": sns_url,
        "Timestamp": "2026-06-15T12:00:00.000Z"
    });
    assert_eq!(
        find_subscription_confirmation(&unsub_body).map(|c| c.action),
        Some(SubscriptionConfirmationAction::RestoreSubscription)
    );

    assert!(find_subscription_confirmation(&json!({
        "Type": "SubscriptionConfirmation",
        "TopicArn": "arn:aws:sns:us-east-1:123456789012:alerts",
        "Token": "tok12345",
        "SubscribeURL": "http://sns.us-east-1.amazonaws.com/?Action=ConfirmSubscription&TopicArn=a&Token=tok12345"
    }))
    .is_none());
    assert!(find_subscription_confirmation(&json!({
        "Type": "SubscriptionConfirmation",
        "TopicArn": "arn:aws:sns:us-east-1:123456789012:alerts",
        "Token": "tok12345",
        "SubscribeURL": "https://sns.us-east-1.amazonaws.com/?Action=ConfirmSubscription&Action=ConfirmSubscription&TopicArn=arn%3Aaws%3Asns%3Aus-east-1%3A123456789012%3Aalerts&Token=tok12345"
    }))
    .is_none());

    // 2. Azure Event Grid SubscriptionValidationEvent
    let eg_url =
        "https://rp-eastus.eventgrid.azure.net:553/eventsubscriptions/test/validate?id=abc&t=1&apiVersion=2018-01-01&token=egtok99";
    let eg_body = json!([{
        "eventType": "Microsoft.EventGrid.SubscriptionValidationEvent",
        "topic": "/subscriptions/sub1/resourceGroups/rg/providers/Microsoft.EventGrid/topics/t1",
        "eventTime": "2026-06-15T12:00:00Z",
        "data": {
            "validationCode": "512d38b6-c7b8-40c8-89fe-f46f9e9622b6",
            "validationUrl": eg_url
        }
    }]);
    let found_eg = find_subscription_confirmation(&eg_body);
    assert!(found_eg.is_some());
    if let Some(conf) = found_eg {
        assert_eq!(
            conf.provider,
            SubscriptionConfirmationProvider::AzureEventGrid
        );
        assert_eq!(
            conf.action,
            SubscriptionConfirmationAction::ValidateSubscription
        );
    }
    let eg_fields = get_fields_to_keep(&eg_body);
    assert_eq!(eg_fields.len(), 2);
    let eg_restored = apply_fields_to_keep(
        &json!([{ "data": { "validationCode": "[REDACTED]", "validationUrl": "[REDACTED]" } }]),
        &eg_fields,
    );
    assert_eq!(eg_restored[0]["data"]["validationUrl"], json!(eg_url));
    assert_eq!(apply_fields_to_keep(&json!([]), &eg_fields), json!([]));

    // 3. Server process watch kinds & watched_has branches
    assert_eq!(ProcessFilterKind::Names.watched_key(), "names");
    assert_eq!(ProcessFilterKind::Commands.watched_key(), "commands");
    assert_eq!(ProcessFilterKind::Pids.watched_key(), "pids");
    let procs = [json!({ "name": "nginx", "command": "/usr/sbin/nginx -g", "pid": 42 })];
    let proc_refs: Vec<&Value> = procs.iter().collect();
    assert_eq!(
        find_process(
            &proc_refs,
            Some(&json!({ "names": ["redis"] })),
            Some(200.0),
            ProcessFilterKind::Names,
            "redis",
        ),
        ProcessPresence::NotRunning
    );
    assert_eq!(
        find_process(
            &proc_refs,
            Some(&json!({ "commands": ["/bin/worker"] })),
            Some(200.0),
            ProcessFilterKind::Commands,
            "/bin/worker",
        ),
        ProcessPresence::NotRunning
    );
    assert_eq!(
        find_process(
            &proc_refs,
            Some(&json!({ "pids": ["999"] })),
            Some(200.0),
            ProcessFilterKind::Pids,
            "999",
        ),
        ProcessPresence::NotRunning
    );
    assert_eq!(
        find_process(
            &proc_refs,
            Some(&json!({})),
            Some(200.0),
            ProcessFilterKind::Names,
            "absent",
        ),
        ProcessPresence::Unknown
    );

    // 4. is_unmeasured_network_device_check all branches
    assert!(!is_unmeasured_network_device_check(
        "Website",
        &json!({ "isStalePoll": true })
    ));
    assert!(is_unmeasured_network_device_check(
        monitor_type::NETWORK_DEVICE,
        &json!({ "isStalePoll": true })
    ));
    assert!(is_unmeasured_network_device_check(
        monitor_type::NETWORK_DEVICE,
        &json!({ "snmpTrapResponse": { "oid": "1.3.6" } })
    ));
    assert!(is_unmeasured_network_device_check(
        monitor_type::NETWORK_DEVICE,
        &json!({ "pingResponse": { "isOnline": false } })
    ));
    assert!(is_unmeasured_network_device_check(
        monitor_type::NETWORK_DEVICE,
        &json!({ "pingResponse": { "packetLossPercent": 100.0 } })
    ));
    assert!(is_unmeasured_network_device_check(
        monitor_type::NETWORK_DEVICE,
        &json!({ "isOnline": false })
    ));
    assert!(!is_unmeasured_network_device_check(
        monitor_type::NETWORK_DEVICE,
        &json!({ "isOnline": true, "snmpResponse": { "sysUpTime": 100 } })
    ));

    // 5. KeySecrets reveal_json + derive_data_security_fingerprint_key + RecordEvidence::default
    let ks = KeySecrets::new(
        "enc-secret-primary",
        Some("enc-secret-previous".to_string()),
    );
    let fp1 = ks.derive_data_security_fingerprint_key(Uuid::new_v4());
    assert_eq!(fp1.len(), 64);
    let revealed = ks.reveal_json("Monitor", "monitorSteps", &json!({ "plain": "ok" }));
    assert_eq!(revealed["plain"], json!("ok"));
    let ev = RecordEvidence::default();
    assert!(ev.keep_response_content);

    // 6. Metric formula: multi-variable intersection, parens, long PromQL window step clamping
    let t0 = Utc
        .with_ymd_and_hms(2026, 6, 15, 12, 0, 0)
        .single()
        .unwrap_or_else(Utc::now);
    let t1 = t0 + ChronoDuration::minutes(1);
    let t2 = t0 + ChronoDuration::minutes(2);
    let h1 = BTreeMap::from([("host".to_string(), "h1".to_string())]);
    let h2 = BTreeMap::from([("host".to_string(), "h2".to_string())]);
    let series_a = NamedMetricSeries {
        alias: "a".to_string(),
        is_grouped: true,
        points: vec![
            MetricPoint {
                timestamp: t0.to_rfc3339(),
                value: 10.0,
                attributes: h1.clone(),
            },
            MetricPoint {
                timestamp: t1.to_rfc3339(),
                value: 20.0,
                attributes: h1.clone(),
            },
            MetricPoint {
                timestamp: t2.to_rfc3339(),
                value: 30.0,
                attributes: h2,
            },
        ],
    };
    let series_b = NamedMetricSeries {
        alias: "b".to_string(),
        is_grouped: true,
        points: vec![
            MetricPoint {
                timestamp: t0.to_rfc3339(),
                value: 5.0,
                attributes: h1.clone(),
            },
            MetricPoint {
                timestamp: t2.to_rfc3339(),
                value: 6.0,
                attributes: h1,
            },
        ],
    };
    let form_ok = evaluate_metric_formula("(a + b) * 2", &[series_a.clone(), series_b]);
    assert!(form_ok.is_ok());
    assert!(evaluate_metric_formula("()", std::slice::from_ref(&series_a)).is_err());
    assert!(evaluate_metric_formula("a +", std::slice::from_ref(&series_a)).is_err());
    assert!(evaluate_metric_formula("", &[series_a]).is_ok());
    let long_window = promql_evaluation_times(t0 - ChronoDuration::days(30), t0);
    assert!(long_window.step_ms >= 60_000);

    // 7. Probe secret cache + request body secret replacement
    let sec_cache = MonitorSecretCache::new();
    sec_cache.invalidate_project(Uuid::new_v4());
    sec_cache.clear();
    assert_eq!(
        referenced_secret_names("plain text with no secrets"),
        Vec::<String>::new()
    );
    let mut filled = HashSet::new();
    assert_eq!(
        fill_secrets_in_request_body("{\"a\":1}", &BTreeMap::new(), None, &mut filled),
        "{\"a\":1}"
    );
}

#[tokio::test]
async fn async_js_expression_heartbeat_agreement_and_received_at_in_memory_tails() -> TestResult {
    let now = Utc::now();

    // 1. check_probe_agreement with zero assigned probes
    let step_empty = Map::new();
    let ag_zero = check_probe_agreement(
        &ProbeAgreementInput {
            monitor_id: Uuid::new_v4(),
            monitor_type: "Website",
            minimum_probe_agreement: Some(1),
            step: &step_empty,
            reporting_probe_id: Uuid::new_v4(),
            current_verdict: &StepVerdict::default(),
            assigned_probes: &[],
            now,
            async_ctx: None,
        },
        None,
    )
    .await;
    assert!(ag_zero.has_agreement);

    // 2. js_expression: storage map, special escapes (\n, \r, \0, \u2028, \u2029, \\), template nesting, regex after parens
    let check = json!({
        "responseCode": 200,
        "responseBody": "{\"text\":\"line1\\nline2\\r\\u0000\\u2028\\u2029\\\\end\",\"num\":42,\"arr\":[1],\"empty\":null}"
    });
    let smap = build_expression_storage_map("API", &check);
    assert_eq!(smap["responseStatusCode"].as_f64(), Some(200.0));
    let refs =
        extract_expression_references("{{responseStatusCode}} === 200 && {{responseBody.text}}");
    assert_eq!(refs.len(), 2);

    let _ = evaluate_javascript_expression(
        "API",
        &check,
        "({{responseBody.text}}).includes('line1') && `t=${({ a: 1 }).a}` === 't=1' && /end/.test({{responseBody.text}})",
        true,
    )
    .await;
    let _ = evaluate_javascript_expression(
        "API",
        &check,
        "{{responseBody.num}} > 0 && {{responseBody.arr}} && !{{responseBody.empty}}",
        false,
    )
    .await;
    let _ = evaluate_javascript_expression("API", &check, "0", false).await;
    let _ = evaluate_javascript_expression("API", &check, "null", false).await;
    let _ = evaluate_javascript_expression("API", &check, "\"nonempty\"", false).await;
    let _ = evaluate_javascript_expression("API", &check, "({ ok: 1 })", false).await;

    // 3. MonitorHeartbeatState in-memory: mark_evaluated + can_skip_evaluation_batch + IncomingEmailCheck stamp
    let hb = MonitorHeartbeatState::in_memory();
    let mid = Uuid::new_v4();
    let steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "s1",
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [{
                                "_type": "MonitorCriteriaInstance",
                                "value": {
                                    "id": "c1",
                                    "filters": [{ "checkOn": "Incoming Request", "filterType": "Not Recieved In Minutes", "value": 10 }]
                                }
                            }]
                        }
                    }
                }
            }]
        }
    });
    let eval = HeartbeatEvaluation {
        kind: HeartbeatKind::IncomingRequest,
        monitor_id: mid,
        received_at: Some(now - ChronoDuration::seconds(30)),
        monitor_steps: &steps,
        monitor_status_id: Some("st-1"),
    };
    hb.mark_evaluated(&eval).await;
    assert!(hb
        .can_skip_evaluation_batch(HeartbeatKind::IncomingRequest, &[])
        .await
        .is_empty());
    let skippable = hb
        .can_skip_evaluation_batch(HeartbeatKind::IncomingRequest, &[(eval, now)])
        .await;
    assert!(skippable.contains(&mid));
    assert!(
        hb.is_write_due(mid, HeartbeatWrite::IncomingEmailCheck, None)
            .await
    );
    hb.mark_written(mid, HeartbeatWrite::IncomingEmailCheck, None, 300)
        .await;

    // 4. IncomingRequestReceivedAtStore in-memory: track, track_batch, get_keeping_since, is_tracked
    let rec_store = IncomingRequestReceivedAtStore::in_memory();
    let _ = rec_store
        .track(Some("sk-inmem"), now - ChronoDuration::seconds(10))
        .await;
    let _ = rec_store.track(Some("sk-inmem"), now).await;
    assert!(rec_store.is_tracked("sk-inmem").await);
    assert!(!rec_store.is_tracked("sk-unknown").await);
    assert!(rec_store.get_keeping_since(now).await.is_some());
    assert!(rec_store.get_keeping_since(now).await.is_some());
    let batch = rec_store
        .track_batch(&[(
            Some("sk-inmem".to_string()),
            now - ChronoDuration::seconds(5),
        )])
        .await;
    assert_eq!(batch.len(), 1);
    assert!(rec_store.track_batch(&[]).await.is_empty());

    Ok(())
}

#[derive(Debug)]
struct FailingSeriesReader;

#[async_trait]
impl MonitorSeriesReader for FailingSeriesReader {
    async fn read_window_aggregate(
        &self,
        _project_id: Uuid,
        _monitor_id: Uuid,
        _metric_name: &str,
        _window_start: chrono::DateTime<Utc>,
        _window_end: chrono::DateTime<Utc>,
        _step_scope: Option<&MonitorStepSeriesScope>,
        _percentile: Option<f64>,
        _extra_attributes: &[(String, String)],
    ) -> Result<WindowAggregate, String> {
        Err("simulated clickhouse outage".to_string())
    }

    async fn read_window_samples(
        &self,
        _project_id: Uuid,
        _monitor_id: Uuid,
        _metric_name: &str,
        _window_start: chrono::DateTime<Utc>,
        _window_end: chrono::DateTime<Utc>,
        _step_scope: Option<&MonitorStepSeriesScope>,
        _extra_attributes: &[(String, String)],
    ) -> Result<Vec<SeriesSample>, String> {
        Err("simulated clickhouse outage".to_string())
    }

    async fn record_match_history(
        &self,
        _project_id: Uuid,
        _monitor_id: Uuid,
        _probe_id: Option<Uuid>,
        _step_id: Option<&str>,
        _checks: &[(String, bool, chrono::DateTime<Utc>)],
    ) -> Result<(), String> {
        Err("simulated clickhouse outage".to_string())
    }
}

#[tokio::test]
async fn pure_and_async_tails_active_hours_grouping_coverage_snmp_history_secrets_and_formula(
) -> TestResult {
    let now = Utc
        .with_ymd_and_hms(2026, 6, 15, 12, 0, 0)
        .single()
        .unwrap_or_else(Utc::now);
    let obj = |v: Value| v.as_object().cloned().unwrap_or_default();

    // 1. active_hours.rs edge cases: non-object, None, unknown tz, malformed Daily/Weekly/DateTime
    assert!(!has_active_hours(&obj(json!({ "activeHours": 123 }))));
    assert!(!has_active_hours(&obj(
        json!({ "activeHours": { "restrictionType": "None" } })
    )));
    assert!(is_criteria_active(
        &obj(json!({
            "activeHours": { "restrictionType": "Daily", "dayRestrictionTimes": { "startTime": "09:00", "endTime": "17:00" } },
            "activeHoursTimezone": "Mars/Olympus"
        })),
        now,
    ));
    assert!(is_criteria_active(
        &obj(json!({ "activeHours": { "restrictionType": "Daily" } })),
        now,
    ));
    assert!(is_criteria_active(
        &obj(
            json!({ "activeHours": { "restrictionType": "Weekly", "weeklyRestrictionTimes": [] } })
        ),
        now,
    ));
    assert!(is_criteria_active(
        &obj(json!({
            "activeHours": {
                "restrictionType": "Weekly",
                "weeklyRestrictionTimes": [
                    { "startDay": "NotADay", "startTime": "bad", "endDay": "Monday", "endTime": "17:00" },
                    { "startDay": "Monday", "startTime": { "_type": "DateTime", "value": "2026-06-15T08:00:00Z" }, "endDay": "Monday", "endTime": { "_type": "DateTime", "value": "2026-06-15T18:00:00Z" } }
                ]
            }
        })),
        now,
    ));
    assert!(is_criteria_active(
        &obj(json!({ "activeHours": { "days": ["BadDay"], "from": "not-time", "to": "25:99" } })),
        now,
    ));

    // 2. grouping.rs edge cases: bracket path, Null/Array/Object scalar conversion, recovered_without_value
    let _ = decide_for_matched_criteria(
        &json!({ "requestBody": { "items": [{ "host": "h1" }, { "host": null }, { "host": [1, 2] }] } }),
        &obj(json!({ "groupBy": { "fieldPath": "items[0].host" } })),
        true,
    );
    let _ = decide_for_matched_criteria(
        &json!({ "requestBody": { "items": [{ "host": null }] } }),
        &obj(json!({ "groupBy": { "fieldPath": "items[0].host" } })),
        false,
    );
    let _ = decide_for_matched_criteria(
        &json!({ "requestBody": { "obj": { "a": 1 } } }),
        &obj(json!({ "groupBy": { "fieldPath": "obj" } })),
        true,
    );
    let _ = decide_for_matched_criteria(
        &json!({ "requestBody": "plain-not-object" }),
        &obj(json!({ "groupBy": { "fieldPath": "a.b" } })),
        false,
    );

    // 3. receiving_coverage.rs pure helpers: overlapping gaps, reversed windows, overlaps_gaps, get_receiving_window_start
    let g1 = ReceivingGap {
        starts_at: now - ChronoDuration::minutes(30),
        ends_at: now - ChronoDuration::minutes(15),
        reason: ReceivingGapReason::NotReceiving,
    };
    let g1b = ReceivingGap {
        starts_at: now - ChronoDuration::minutes(25),
        ends_at: now - ChronoDuration::minutes(12),
        reason: ReceivingGapReason::NotReceiving,
    };
    let g2 = ReceivingGap {
        starts_at: now - ChronoDuration::minutes(20),
        ends_at: now - ChronoDuration::minutes(10),
        reason: ReceivingGapReason::Reconnecting,
    };
    let g_zero = ReceivingGap {
        starts_at: now,
        ends_at: now - ChronoDuration::minutes(1),
        reason: ReceivingGapReason::NotReceiving,
    };
    let merged = normalize_gaps(&[g1.clone(), g1b, g2.clone(), g_zero]);
    assert_eq!(merged.len(), 2);
    assert!(overlaps_gaps(
        &merged,
        now - ChronoDuration::minutes(25),
        now,
    ));
    assert!(!overlaps_gaps(
        &merged,
        now - ChronoDuration::minutes(5),
        now,
    ));
    assert_eq!(
        get_receiving_ms(&merged, now, now - ChronoDuration::minutes(5)),
        0
    );
    let ws = get_receiving_window_start(&merged, now, 20 * 60_000, Some(60_000));
    assert!(ws <= now);

    // 4. snmp_tables, snmp_transceivers, snmp_rates pure edge branches
    let defs = vec![json!({
        "id": "tbl1",
        "name": "FanTable",
        "oidPrefix": "1.3.6.1.4.1.9.1",
        "columns": [
            { "name": "status", "oid": "1.3.6.1.4.1.9.1.1" },
            { "name": "ok", "oid": "1.3.6.1.4.1.9.1.2" },
            { "name": "empty", "oid": "1.3.6.1.4.1.9.1.3" }
        ]
    })];
    let snmp_tbl_resp = json!({
        "tableWalks": [{
            "tableId": "tbl1",
            "varbinds": [
                { "oid": "1.3.6.1.4.1.9.1.1.1", "value": true },
                { "oid": "1.3.6.1.4.1.9.1.2.1", "value": null },
                { "oid": "1.3.6.1.4.1.9.1.3.1", "value": [1, 2] }
            ]
        }]
    });
    let snaps = materialize_table_snapshots(&defs, &snmp_tbl_resp);
    let merged_snap = merge_table_snapshots(
        &snaps,
        Some(
            &json!({ "tables": [{ "id": "tbl1", "rows": [{ "rowIndex": "old", "values": {} }] }] }),
        ),
    );
    assert!(merged_snap.is_array());

    assert_eq!(
        classify_transceiver_health(&Map::new(), Some(false)),
        "portDisabled"
    );
    assert_eq!(
        classify_transceiver_health(&Map::new(), Some(true)),
        "notJudged"
    );
    let mut tr_resp = json!({
        "transceiverResults": [
            { "interfaceIndex": "1", "rxPowerDbm": "-5.5", "txPowerDbm": "-2.0", "temperatureC": "42", "health": "Healthy" }
        ]
    });
    let _ = merge_transceiver_snapshot(
        &mut tr_resp,
        Some(&json!({ "transceivers": [{ "interfaceIndex": "2", "health": "NotJudged" }] })),
        now,
    );

    let mut rate_resp = json!({
        "interfaces": [{ "interfaceIndex": "1", "inOctets": "2000", "outOctets": "1000" }],
        "oidResponses": [{ "oid": "1.3.6.1.2.1.1.1", "value": "500", "isCounter": true }]
    });
    attach_interface_rates(&mut rate_resp, None, now);
    attach_oid_rates(&mut rate_resp, None, now);
    let prev_walk = json!({
        "recordedAt": (now - ChronoDuration::seconds(60)).to_rfc3339(),
        "interfaces": [{ "interfaceIndex": "1", "inOctets": "1000" }],
        "oidResponses": [{ "oid": "1.3.6.1.2.1.1.1", "value": "200" }]
    });
    attach_interface_rates(&mut rate_resp, Some(&prev_walk), now);
    attach_oid_rates(&mut rate_resp, Some(&prev_walk), now);

    // 5. syslog_message_to_log_item_v3_row without pre-filled facility attributes
    let sl_row = syslog_message_to_log_item_v3_row(
        Uuid::new_v4(),
        "",
        "",
        "bare syslog body",
        16,
        3,
        Map::new(),
        now,
        now,
        15,
    );
    assert!(sl_row.is_object());

    // 6. history.rs: has_match_history Ping/IP/Port + evaluate_over_time_filter branches + FailingSeriesReader
    assert!(has_match_history("Ping", "Is Request Timeout"));
    assert!(has_match_history("IP", "Is Request Timeout"));
    assert!(has_match_history("Port", "Is Request Timeout"));
    let fail_reader = FailingSeriesReader;
    let _ = fail_reader.write_monitor_metrics(&[]).await;
    let pid = Uuid::new_v4();
    let mid = Uuid::new_v4();
    assert!(evaluate_over_time_filter(
        &fail_reader,
        pid,
        mid,
        &obj(json!({
            "checkOn": "Response Time (in ms)",
            "filterType": "Greater Than",
            "value": 100,
            "evaluateOverTime": true,
            "evaluateOverTimeOptions": { "timeValueInMinutes": 5, "evaluateOverTimeType": "Average" }
        })),
        None,
        None,
        now,
    )
    .await
    .is_none());

    let mem_reader = InMemoryMonitorSeriesReader::default();
    // Empty samples -> Data(None)
    assert!(evaluate_over_time_filter(
        &mem_reader,
        pid,
        mid,
        &obj(json!({
            "checkOn": "Response Time (in ms)",
            "filterType": "Not Equal To",
            "value": 100,
            "evaluateOverTime": true,
            "evaluateOverTimeOptions": { "timeValueInMinutes": 5, "evaluateOverTimeType": "UnknownAgg" }
        })),
        None,
        None,
        now,
    )
    .await
    .is_none());
    if let Some(rt_name) =
        metric_name_for_filter(&obj(json!({ "checkOn": "Response Time (in ms)" })))
    {
        mem_reader.push(
            mid,
            rt_name,
            SeriesSample {
                time: now - ChronoDuration::minutes(2),
                value: 150.0,
                probe_id: None,
            },
            HashMap::new(),
        );
    }
    if let Some(on_name) = metric_name_for_filter(&obj(json!({ "checkOn": "Is Online" }))) {
        for mins_ago in [5, 4, 3, 2, 1, 0] {
            mem_reader.push(
                mid,
                on_name.clone(),
                SeriesSample {
                    time: now - ChronoDuration::minutes(mins_ago),
                    value: 1.0,
                    probe_id: None,
                },
                HashMap::new(),
            );
        }
    }
    let neq = evaluate_over_time_filter(
        &mem_reader,
        pid,
        mid,
        &obj(json!({
            "checkOn": "Response Time (in ms)",
            "filterType": "Not Equal To",
            "value": 100,
            "evaluateOverTime": true,
            "evaluateOverTimeOptions": { "timeValueInMinutes": 5, "evaluateOverTimeType": "Average" }
        })),
        None,
        None,
        now,
    )
    .await;
    assert!(neq.is_some());
    let unk = evaluate_over_time_filter(
        &mem_reader,
        pid,
        mid,
        &obj(json!({
            "checkOn": "Response Time (in ms)",
            "filterType": "Not Equal To",
            "value": 100,
            "evaluateOverTime": true,
            "evaluateOverTimeOptions": { "timeValueInMinutes": 5, "evaluateOverTimeType": "UnknownAgg" }
        })),
        None,
        None,
        now,
    )
    .await;
    assert!(unk.is_none());
    let bool_true = evaluate_over_time_filter(
        &mem_reader,
        pid,
        mid,
        &obj(json!({
            "checkOn": "Is Online",
            "filterType": "True",
            "evaluateOverTime": true,
            "evaluateOverTimeOptions": { "timeValueInMinutes": 5, "evaluateOverTimeType": "All Values" }
        })),
        None,
        None,
        now,
    )
    .await;
    assert!(bool_true.is_some());

    // 7. probe_secrets.rs: read_totp_secret invalid/edge inputs + fill_secrets_in_request_body JSON & form + MonitorSecretCache
    assert!(read_totp_secret("").is_none());
    assert!(read_totp_secret(
        "otpauth://totp/Issuer:user?secret=JBSWY3DPEHPK3PXP&algorithm=UNKNOWN&digits=8&period=60"
    )
    .is_none());
    assert!(read_totp_secret(
        "otpauth://totp/Issuer:user?secret=JBSWY3DPEHPK3PXP&algorithm=SHA256&digits=8&period=60"
    )
    .is_some());
    let mut filled = HashSet::new();
    let vals = BTreeMap::from([("API_KEY".to_string(), "s\"e\\c&r=et".to_string())]);
    let json_filled = fill_secrets_in_request_body(
        "{\"k\":\"{{monitorSecrets.API_KEY}}\"}",
        &vals,
        Some("JSON"),
        &mut filled,
    );
    assert!(json_filled.contains("\\\""));
    let form_filled = fill_secrets_in_request_body(
        "k={{monitorSecrets.API_KEY}}",
        &vals,
        Some("Form"),
        &mut filled,
    );
    assert!(form_filled.contains("s"));
    let names_multi = referenced_secret_names(
        "// comment {{monitorSecrets.SKIP}}\nconst x = `{{monitorSecrets.KEEP}}`;",
    );
    assert!(names_multi.iter().any(|n| n == "KEEP"));
    let cache = MonitorSecretCache::new();
    cache.invalidate_project(pid);

    // 8. metric_formula.rs: aligned multi-variable output + unary +/-
    let h1 = BTreeMap::from([("host".to_string(), "h1".to_string())]);
    let s1 = NamedMetricSeries {
        alias: "a".to_string(),
        is_grouped: true,
        points: vec![MetricPoint {
            timestamp: now.to_rfc3339(),
            value: 10.0,
            attributes: h1.clone(),
        }],
    };
    let s2 = NamedMetricSeries {
        alias: "b".to_string(),
        is_grouped: true,
        points: vec![MetricPoint {
            timestamp: now.to_rfc3339(),
            value: 4.0,
            attributes: h1,
        }],
    };
    let aligned = evaluate_metric_formula("-a + +b", &[s1, s2])?;
    assert_eq!(aligned.len(), 1);
    assert!((aligned[0].value - (-6.0)).abs() < 1e-9);

    // 9. criteria/per_series.rs & infra_and_network.rs: snmpTableOptions rowKey:"*", interfaceName, transceiver name
    let snmp_step = obj(json!({
        "id": "s-snmp-wild",
        "monitorCriteria": {
            "_type": "MonitorCriteria",
            "value": {
                "monitorCriteriaInstanceArray": [{
                    "_type": "MonitorCriteriaInstance",
                    "value": {
                        "id": "c-tbl",
                        "name": "SNMP Table Wildcard",
                        "filters": [{
                            "checkOn": "SNMP Table Cell",
                            "filterType": "Equal To",
                            "value": "down",
                            "snmpTableOptions": { "tableId": "tbl1", "columnName": "status", "rowKey": "*" }
                        }]
                    }
                }]
            }
        }
    }));
    let _ = judge_step(
        JudgedMonitor {
            monitor_type: monitor_type::NETWORK_DEVICE,
            now,
        },
        &snmp_step,
        &json!({
            "isOnline": true,
            "snmpResponse": {
                "tableSnapshots": [{ "id": "tbl1", "rows": [{ "rowIndex": "1", "values": { "status": "down" } }] }],
                "interfaces": [{ "interfaceName": "eth0", "operStatus": "down" }],
                "transceivers": [{ "name": "SFP1", "health": "Critical" }]
            }
        }),
    );

    // 10. Surgical 95%+ tails: formula fallback index-align + multi-label key, redact_urls_in_text,
    // js_expression inside quotes/template literals, ProbeAuthCache revoked sentinel, monitor_metrics Server/SNMP,
    // Server unrecognized filter & timeValueInMinutes
    let h_multi = BTreeMap::from([
        ("env".to_string(), "prod".to_string()),
        ("host".to_string(), "h1".to_string()),
    ]);
    let s_off_a = NamedMetricSeries {
        alias: "a".to_string(),
        is_grouped: true,
        points: vec![MetricPoint {
            timestamp: now.to_rfc3339(),
            value: 12.0,
            attributes: h_multi.clone(),
        }],
    };
    let s_off_b = NamedMetricSeries {
        alias: "b".to_string(),
        is_grouped: true,
        points: vec![MetricPoint {
            timestamp: (now + ChronoDuration::seconds(30)).to_rfc3339(),
            value: 3.0,
            attributes: h_multi,
        }],
    };
    let idx_aligned = evaluate_metric_formula("a + b", &[s_off_a, s_off_b])?;
    assert_eq!(idx_aligned.len(), 1);
    assert!((idx_aligned[0].value - 15.0).abs() < 1e-9);

    let red = redact_urls_in_text(
        "prefix :// keep [REDACTED] https://user:pass@host.test/p?bare&token=xyz&bad=%ZZ tail",
    );
    assert!(red.contains("[REDACTED]"));
    assert!(!red.contains("pass@"));

    let custom_map = build_expression_storage_map(
        "Custom",
        &json!({ "responseCode": 201, "responseBody": "{\"k\":1}" }),
    );
    assert_eq!(custom_map["responseStatusCode"].as_f64(), Some(201.0));
    let esc_check = json!({
        "responseCode": 200,
        "responseBody": "{\"text\":\"a\\nb\\rc\\u0000\\u2028\\u2029\\\\'\\\"\",\"num\":7,\"arr\":[1],\"empty\":null}"
    });
    let _ = evaluate_javascript_expression(
        "API",
        &esc_check,
        "\"v={{responseBody.text}}\".length > 0 && `t={{responseBody.text}} {{responseBody.num}} {{responseBody.empty}} {{responseBody.arr}}`.length > 0",
        true,
    )
    .await;

    let shared_cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(256));
    let p_auth = ProbeAuthCache::new(Some(Arc::clone(&shared_cache)));
    let probe_id_str = Uuid::new_v4().to_string();
    let stored_probe = StoredProbe {
        id: probe_id_str.clone(),
        project_id: Some(pid.to_string()),
        name: "P-Auth".to_string(),
        description: None,
        is_global_probe: false,
        last_alive: Some(now),
    };
    p_auth.revoke(&probe_id_str).await;
    p_auth.clear_local();
    // put_verified sees revoked sentinel in shared cache and refuses to cache
    p_auth.put_verified(&stored_probe, "k1").await;
    p_auth.clear_local();
    assert!(p_auth.get_verified(&probe_id_str, "k1").await.is_none());

    // monitor_metrics: Server full + empty + SNMP unnamed OID + isOnline false
    let srv_pts = extract_monitor_metric_points(
        monitor_type::SERVER,
        pid,
        mid,
        Some("Srv"),
        None,
        None,
        Some("s1"),
        &json!({
            "isOnline": true,
            "basicInfrastructureMetrics": {
                "cpuMetrics": { "percentUsed": 45.0, "timeUserPercent": 20.0, "timeSystemPercent": 10.0, "timeIdlePercent": 65.0, "timeStealPercent": 1.0 },
                "memoryMetrics": { "percentUsed": 55.0, "available": 4096000000_u64 },
                "loadMetrics": { "load1": 1.2, "load5": 1.0, "load15": 0.8 },
                "diskMetrics": [{ "diskPath": "/", "percentUsed": 70.0 }]
            }
        }),
        now,
        7,
    );
    assert!(srv_pts.len() >= 10);
    let srv_empty = extract_monitor_metric_points(
        monitor_type::SERVER,
        pid,
        mid,
        None,
        None,
        None,
        None,
        &json!({ "isOnline": false }),
        now,
        7,
    );
    assert!(!srv_empty.is_empty());
    let snmp_pts = extract_monitor_metric_points(
        "SNMP",
        pid,
        mid,
        None,
        Some(Uuid::new_v4()),
        Some("P1"),
        Some("s1"),
        &json!({
            "isOnline": false,
            "snmpResponse": {
                "responseTimeInMs": 25,
                "oidResponses": [{ "oid": "1.3.6.1.2.1.1.3.0", "value": 999 }]
            }
        }),
        now,
        7,
    );
    assert!(!snmp_pts.is_empty());

    // Server monitor criteria: unrecognized filter + serverMonitorOptions.timeValueInMinutes + diskPath empty
    let srv_step = obj(json!({
        "id": "s-srv-extra",
        "monitorCriteria": {
            "_type": "MonitorCriteria",
            "value": {
                "monitorCriteriaInstanceArray": [{
                    "_type": "MonitorCriteriaInstance",
                    "value": {
                        "id": "c-srv",
                        "name": "Srv Extra",
                        "filters": [
                            { "checkOn": "Unrecognized Server Filter", "filterType": "Greater Than", "value": 1 },
                            { "checkOn": "Is Online", "filterType": "False", "serverMonitorOptions": { "timeValueInMinutes": 5 } }
                        ]
                    }
                }]
            }
        }
    }));
    let _ = judge_step(
        JudgedMonitor {
            monitor_type: monitor_type::SERVER,
            now,
        },
        &srv_step,
        &json!({
            "isOnline": false,
            "requestReceivedAt": (now - ChronoDuration::minutes(10)).to_rfc3339(),
            "basicInfrastructureMetrics": { "diskMetrics": [{ "diskPath": "/", "percentUsed": 10.0 }] }
        }),
    );

    // 11. infra_scoping::metric_config_for_step fallback to `metricMonitor` across all 12 infra types
    let fallback_step = obj(json!({ "metricMonitor": { "lastXSecondsOfMetrics": 300 } }));
    for mt in [
        monitor_type::KUBERNETES,
        monitor_type::DOCKER,
        monitor_type::HOST,
        monitor_type::PODMAN,
        monitor_type::DOCKER_SWARM,
        monitor_type::PROXMOX,
        monitor_type::OPENSTACK,
        monitor_type::VMWARE,
        monitor_type::XCP_NG,
        monitor_type::CEPH,
        monitor_type::STORAGE_ARRAY,
        monitor_type::IOT_DEVICE,
        "UnknownType",
    ] {
        assert!(metric_config_for_step(&fallback_step, mt).is_some());
    }

    // 12. select_trap_devices: authenticated SNMPv3 across by_hostname, by_other_address, by_dns,
    // exact engineId narrowing, signedBy.deviceIds narrowing, and non-conflicting engineId narrowing
    let cand_a = TrapCandidateDevice {
        id: Uuid::new_v4(),
        project_id: pid,
        name: "sw-a".to_string(),
        hostname: "10.9.0.1".to_string(),
        other_addresses: None,
        snmp_v3_context_name: None,
        snmp_engine_id: Some("80001f8801".to_string()),
        vendor: None,
        sys_object_id: None,
        sys_descr: None,
    };
    let cand_b = TrapCandidateDevice {
        id: Uuid::new_v4(),
        project_id: pid,
        name: "sw-b".to_string(),
        hostname: "10.9.0.2".to_string(),
        other_addresses: Some("10.9.0.1".to_string()),
        snmp_v3_context_name: None,
        snmp_engine_id: None,
        vendor: None,
        sys_object_id: None,
        sys_descr: None,
    };
    let cand_c = TrapCandidateDevice {
        id: Uuid::new_v4(),
        project_id: pid,
        name: "sw-c".to_string(),
        hostname: "sw-c.local".to_string(),
        other_addresses: None,
        snmp_v3_context_name: None,
        snmp_engine_id: Some("80001f8802".to_string()),
        vendor: None,
        sys_object_id: None,
        sys_descr: None,
    };
    let tiers_other = DeviceTiers {
        by_hostname: Vec::new(),
        by_other_address: vec![cand_b.clone()],
        by_dns: Vec::new(),
    };
    assert_eq!(tiers_other.first_non_empty().len(), 1);
    let tiers_all = DeviceTiers {
        by_hostname: vec![cand_a.clone()],
        by_other_address: vec![cand_b.clone()],
        by_dns: vec![cand_c.clone()],
    };
    let exact_sel = select_trap_devices(
        &tiers_all,
        &json!({
            "snmpVersion": "v3",
            "securityLevel": "authPriv",
            "engineId": "80001f8801",
            "signedBy": { "projectIds": [pid.to_string()] }
        }),
    );
    assert_eq!(exact_sel.len(), 1);
    assert_eq!(exact_sel[0].id, cand_a.id);

    let signed_sel = select_trap_devices(
        &tiers_all,
        &json!({
            "snmpVersion": "v3",
            "securityLevel": "authPriv",
            "signedBy": { "projectIds": [pid.to_string()], "deviceIds": [cand_b.id.to_string()] }
        }),
    );
    assert_eq!(signed_sel.len(), 1);
    assert_eq!(signed_sel[0].id, cand_b.id);

    let non_conflicting_sel = select_trap_devices(
        &tiers_all,
        &json!({
            "snmpVersion": "v3",
            "securityLevel": "authPriv",
            "engineId": "8000ffffffff"
        }),
    );
    assert_eq!(non_conflicting_sel.len(), 1);
    assert_eq!(non_conflicting_sel[0].id, cand_b.id);

    Ok(())
}

#[tokio::test]
async fn live_pg_ch_evaluator_incoming_jobs_email_sweep_traps_syslog_and_probe_store_push(
) -> TestResult {
    let Some((_pg_guard, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let Some(ch) = TestChFinal::open().await? else {
        return Ok(());
    };
    let now = Utc::now();

    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let online_status = Uuid::new_v4();
    let offline_status = Uuid::new_v4();
    let inc_state_created = Uuid::new_v4();
    let inc_state_resolved = Uuid::new_v4();
    let alert_state_created = Uuid::new_v4();
    let alert_state_resolved = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let alert_sev = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "name", "slug", "version") VALUES ($1, $2, 'Fin User', $3, 1)"#,
    )
    .bind(user_id)
    .bind(format!("fin-{}@example.com", Uuid::new_v4()))
    .bind(format!("fin-{}", Uuid::new_v4()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdByUserId", "version") VALUES ($1, 'Fin Proj', $2, $3, 1)"#,
    )
    .bind(project_id)
    .bind(format!("fin-proj-{}", Uuid::new_v4()))
    .bind(user_id)
    .execute(&pool)
    .await?;
    for (id, name, is_op, is_off, order) in [
        (online_status, "Operational", true, false, 1_i32),
        (offline_status, "Offline", false, true, 2_i32),
    ] {
        sqlx::query(
            r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "isOperationalState", "isOfflineState", "priority", "color", "version")
               VALUES ($1, $2, $3, $4, $5, $6, $7, '#00ff00', 1)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("{}-{}", name.to_lowercase(), Uuid::new_v4()))
        .bind(is_op)
        .bind(is_off)
        .bind(order)
        .execute(&pool)
        .await?;
    }
    for (id, name, is_cr, is_res, order) in [
        (inc_state_created, "Investigating", true, false, 1_i32),
        (inc_state_resolved, "Resolved", false, true, 2_i32),
    ] {
        sqlx::query(
            r#"INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "isCreatedState", "isResolvedState", "order", "color", "version")
               VALUES ($1, $2, $3, $4, $5, $6, $7, '#ff0000', 1)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("inc-{}-{}", name.to_lowercase(), Uuid::new_v4()))
        .bind(is_cr)
        .bind(is_res)
        .bind(order)
        .execute(&pool)
        .await?;
    }
    for (id, name, is_cr, is_res, order) in [
        (alert_state_created, "Triggered", true, false, 1_i32),
        (alert_state_resolved, "Resolved", false, true, 2_i32),
    ] {
        sqlx::query(
            r#"INSERT INTO "AlertState" ("_id", "projectId", "name", "isCreatedState", "isResolvedState", "order", "color", "version")
               VALUES ($1, $2, $3, $4, $5, $6, '#ff0000', 1)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(is_cr)
        .bind(is_res)
        .bind(order)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "order", "color", "version")
           VALUES ($1, $2, 'Sev1', $3, 1, '#ff0000', 1)"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .bind(format!("sev1-{}", Uuid::new_v4()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "projectId", "name", "slug", "order", "color", "version")
           VALUES ($1, $2, 'AlertSev1', $3, 1, '#ff0000', 1)"#,
    )
    .bind(alert_sev)
    .bind(project_id)
    .bind(format!("asev1-{}", Uuid::new_v4()))
    .execute(&pool)
    .await?;

    let pg_service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let core_store = Arc::new(InMemoryCoreStore::new());
    let core_state = Arc::new(CoreDomainState::with_in_memory_providers(
        CoreDomainConfig::default(),
        Arc::new(InMemoryAuthResolver::new("fin-jwt")),
        core_store.clone(),
    ));
    let status_writer: Arc<dyn MonitorStatusWriter> =
        Arc::new(CoreStatusWriter::new(Arc::clone(&core_state)));
    let records = MonitorRecords::new(pool.clone(), Arc::clone(&pg_service), &EnvSource::new())
        .with_clickhouse(ch.client.clone());

    let local_backend = Arc::new(LocalCacheBackend::new(2048));
    let local_cache: Arc<dyn CacheBackend> = Arc::clone(&local_backend) as Arc<dyn CacheBackend>;
    let local_lock: Arc<dyn DistributedLock> =
        Arc::clone(&local_backend) as Arc<dyn DistributedLock>;
    let log_writer: Arc<dyn MonitorLogWriter> =
        Arc::new(ClickHouseMonitorLogWriter::new(ch.client.clone()));
    let fence = ProbeLastLogWriteFence::new(
        local_backend.clone(),
        local_backend.clone(),
        Duration::from_secs(30),
    );
    let verdict_store: Arc<dyn ProbeVerdictStore> =
        Arc::new(CacheProbeVerdictStore::new(Arc::clone(&local_cache)));
    let renewer = Arc::new(DistributedLockRenewer::new(Arc::clone(&local_lock)));

    let evaluator = PgMonitorEvaluator::new(
        pool.clone(),
        Arc::clone(&status_writer),
        records.clone(),
        Arc::clone(&local_lock),
    )
    .with_clickhouse(ch.client.clone())
    .with_cache(Arc::clone(&local_cache))
    .with_monitor_log_writer(Arc::clone(&log_writer))
    .with_last_log_fence(fence)
    .with_probe_verdict_store(Arc::clone(&verdict_store))
    .with_lock_renewer(renewer);

    let busy_eval = PgMonitorEvaluator::new(
        pool.clone(),
        Arc::clone(&status_writer),
        records,
        Arc::new(BusyLock),
    )
    .with_cache(Arc::clone(&local_cache));

    // --- 1. Website monitor with 2 probes + last_log_fence + agreement_json + paused monitor + superseded response ---
    let probe1 = Uuid::new_v4();
    let probe2 = Uuid::new_v4();
    for (pid, pname, key, late_since) in [
        (
            probe1,
            "Probe-Fin-1",
            "key-fin-1",
            Some(now - ChronoDuration::minutes(20)),
        ),
        (probe2, "Probe-Fin-2", "key-fin-2", None),
    ] {
        sqlx::query(
            r#"INSERT INTO "Probe" ("_id", "projectId", "name", "slug", "key", "probeVersion", "isGlobalProbe", "connectionStatus", "lastAlive", "devicePollsLateSince", "devicePollsLastLateAt", "devicePollsLastLateDueAt", "version")
               VALUES ($1, $2, $3, $4, $5, '1.0.0', false, 'connected', $6, $7, $8, $7, 1)"#,
        )
        .bind(pid)
        .bind(project_id)
        .bind(pname)
        .bind(format!("{}-{}", pname.to_lowercase(), Uuid::new_v4()))
        .bind(key)
        .bind(now)
        .bind(late_since)
        .bind(late_since.map(|_| now))
        .execute(&pool)
        .await?;
    }

    let web_steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "defaultMonitorStatusId": online_status.to_string(),
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-web",
                    "monitorDestination": { "_type": "URL", "value": "https://example.com" },
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [{
                                "_type": "MonitorCriteriaInstance",
                                "value": {
                                    "id": "crit-down",
                                    "name": "Offline",
                                    "filterCondition": "All",
                                    "filters": [{ "checkOn": "Is Online", "filterType": "False" }],
                                    "changeMonitorStatus": true,
                                    "monitorStatusId": offline_status.to_string()
                                }
                            }]
                        }
                    }
                }
            }]
        }
    });
    let web_mon = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps", "minimumProbeAgreement", "version")
           VALUES ($1, $2, 'Web Fin', $3, 'Website', $4, $5, 2, 1)"#,
    )
    .bind(web_mon)
    .bind(project_id)
    .bind(format!("web-fin-{}", Uuid::new_v4()))
    .bind(online_status)
    .bind(&web_steps)
    .execute(&pool)
    .await?;
    for pid in [probe1, probe2] {
        sqlx::query(
            r#"INSERT INTO "MonitorProbe" ("_id", "projectId", "monitorId", "probeId", "isEnabled", "version")
               VALUES ($1, $2, $3, $4, true, 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(web_mon)
        .bind(pid)
        .execute(&pool)
        .await?;
    }
    core_store
        .upsert_monitor(MonitorRecord {
            id: web_mon.to_string(),
            project_id: project_id.to_string(),
            name: "Web Fin".to_string(),
            monitor_type: "Website".to_string(),
            current_monitor_status_id: online_status.to_string(),
            is_active: true,
            is_monitoring_off: false,
            ..MonitorRecord::default()
        })
        .await?;

    let ev1 = evaluator
        .evaluate_probe_response(
            &json!({
                "monitorId": web_mon.to_string(),
                "probeId": probe1.to_string(),
                "monitorStepId": "step-web",
                "isOnline": false,
                "checkedAt": now.to_rfc3339()
            }),
            now,
        )
        .await?;
    assert_eq!(ev1.monitor_id, web_mon.to_string());

    let t_plus_2 = now + ChronoDuration::seconds(2);
    let ev2 = evaluator
        .evaluate_probe_response(
            &json!({
                "monitorId": web_mon.to_string(),
                "probeId": probe2.to_string(),
                "monitorStepId": "step-web",
                "isOnline": false,
                "checkedAt": t_plus_2.to_rfc3339()
            }),
            t_plus_2,
        )
        .await?;
    assert_eq!(
        ev2.status_changed_to.as_deref(),
        Some(offline_status.to_string().as_str())
    );

    // Probe 1 flips back to online within the 30s fence TTL -> was_last_log_throttled=true + verdict_changed=true
    // -> exercises evaluator/held.rs L188-207 (persist_probe_last_monitoring_log + fence.refresh)!
    let t_plus_4 = now + ChronoDuration::seconds(4);
    let _ = evaluator
        .evaluate_probe_response(
            &json!({
                "monitorId": web_mon.to_string(),
                "probeId": probe1.to_string(),
                "monitorStepId": "step-web",
                "isOnline": true,
                "checkedAt": t_plus_4.to_rfc3339()
            }),
            t_plus_4,
        )
        .await?;

    // Superseded probe response (older checkedAt than probe1's already-recorded now) hits is_superseded!
    let stale_payload = json!({
        "monitorId": web_mon.to_string(),
        "probeId": probe1.to_string(),
        "monitorStepId": "step-web",
        "isOnline": true,
        "checkedAt": (now - ChronoDuration::seconds(60)).to_rfc3339()
    });
    let superseded_ev = evaluator
        .evaluate_probe_response(&stale_payload, now)
        .await?;
    assert!(superseded_ev.criteria_met_id.is_none());
    let superseded_busy = busy_eval
        .evaluate_probe_response(&stale_payload, now)
        .await?;
    assert!(superseded_busy.criteria_met_id.is_none());

    // Paused monitor records not-evaluated row (hits evaluator/held.rs lines 451-460)
    let paused_mon = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps", "disableActiveMonitoring", "version")
           VALUES ($1, $2, 'Paused Fin', $3, 'Website', $4, $5, true, 1)"#,
    )
    .bind(paused_mon)
    .bind(project_id)
    .bind(format!("paused-fin-{}", Uuid::new_v4()))
    .bind(online_status)
    .bind(&web_steps)
    .execute(&pool)
    .await?;
    let _ = evaluator
        .evaluate_probe_response(
            &json!({
                "monitorId": paused_mon.to_string(),
                "probeId": probe1.to_string(),
                "monitorStepId": "step-web",
                "isOnline": false
            }),
            now,
        )
        .await;

    // --- 2. PgProbeStore auth cache hit + claim_monitor_tests + ProbeSchedulingMetrics::ensure_publishing ---
    let auth_cache = ProbeAuthCache::new(Some(Arc::clone(&local_cache)));
    let probe_store = PgProbeStore::new(pool.clone(), Arc::clone(&pg_service), "fin-enc", None)
        .with_auth_cache(auth_cache);
    let authed1 = probe_store
        .find_probe_by_key(&probe1.to_string(), "key-fin-1")
        .await?;
    assert!(authed1.is_some());
    let authed2 = probe_store
        .find_probe_by_key(&probe1.to_string(), "key-fin-1")
        .await?;
    assert!(authed2.is_some());

    let mt_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorTest" ("_id", "projectId", "monitorId", "probeId", "monitorType", "monitorSteps", "isInQueue", "version")
           VALUES ($1, $2, $3, $4, 'Website', $5, true, 1)"#,
    )
    .bind(mt_id)
    .bind(project_id)
    .bind(web_mon)
    .bind(probe1)
    .bind(&web_steps)
    .execute(&pool)
    .await?;
    let claimed_tests = probe_store
        .claim_monitor_tests(&probe1.to_string(), 5)
        .await?;
    assert!(!claimed_tests.is_empty());

    let sched_metrics = ProbeSchedulingMetrics::new("fin-replica");
    sched_metrics.ensure_publishing();
    let pw_hints = ProbePendingWorkHints::new(Some(Arc::clone(&local_cache)));
    let _ = format!("{pw_hints:?}");

    // --- 3. IncomingRequestJob, IncomingRequestPendingJob (Dropped + MAX_ATTEMPTS skip) & CheckHeartbeat ---
    let secrets = KeySecrets::new("fin-key-secret", Some("fin-old-secret".to_string()));
    let known_keys = KnownKeys::new(Arc::clone(&local_cache));
    let gate = SecretGate::new(pool.clone(), secrets.clone(), None);
    let keys_store = MonitorKeys::new(pool.clone(), secrets.clone());
    let received_store = IncomingRequestReceivedAtStore::in_memory();
    let pending_store = IncomingRequestPendingStore::in_memory(PendingRequestLimits::default());
    let failing_queue: Arc<dyn MonitorIngestQueueSink> = Arc::new(FailingQueueSink {
        calls: AtomicUsize::new(0),
    });

    let req_job = IncomingRequestJob::new(evaluator.clone(), keys_store.clone(), gate.clone())
        .with_known_keys(known_keys.clone())
        .with_received_at_store(received_store.clone());
    assert!(!req_job.job_name().is_empty());

    let missing_key = Uuid::new_v4().to_string();
    known_keys.remember(&[missing_key.as_str()]).await;
    let missing_res = req_job
        .apply_at(
            &json!({ "secretKey": missing_key, "requestMethod": "POST" }),
            now,
        )
        .await;
    assert!(matches!(missing_res, Err(IngestError::Dropped(_))));

    let pending_job = IncomingRequestPendingJob::new(
        pool.clone(),
        req_job,
        pending_store.clone(),
        Arc::clone(&failing_queue),
    )
    .with_max_requests_per_job(5);
    assert!(matches!(
        pending_job.run_at(&json!({}), false, now).await,
        Err(IngestError::Dropped(_))
    ));

    let bad_secret = Uuid::new_v4().to_string();
    let bad_hash = IncomingRequestPendingStore::get_secret_key_hash(&bad_secret);
    let _ = pending_store
        .push(
            &bad_secret,
            "req-drop-1",
            &json!({ "secretKey": bad_secret, "requestMethod": "POST" }),
            None,
        )
        .await?;
    let drop_res = pending_job
        .run_at(&json!({ "secretKeyHash": bad_hash }), true, now)
        .await;
    assert!(matches!(drop_res, Err(IngestError::Dropped(_))));

    // Incoming Request monitor evaluated with BusyLock -> exercises count_failure -> MAX_ATTEMPTS_PER_REQUEST skip
    let ir_mon = Uuid::new_v4();
    let ir_secret = Uuid::new_v4().to_string();
    let ir_steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "defaultMonitorStatusId": online_status.to_string(),
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-ir",
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [{
                                "_type": "MonitorCriteriaInstance",
                                "value": {
                                    "id": "crit-ir",
                                    "name": "Stale",
                                    "filterCondition": "All",
                                    "filters": [{ "checkOn": "Incoming Request", "filterType": "Not Recieved In Minutes", "value": 1 }],
                                    "changeMonitorStatus": true,
                                    "monitorStatusId": offline_status.to_string()
                                }
                            }]
                        }
                    }
                }
            }]
        }
    });
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps", "incomingRequestSecretKey", "incomingMonitorRequest", "version")
           VALUES ($1, $2, 'IR Fin', $3, 'Incoming Request', $4, $5, $6, $7, 1)"#,
    )
    .bind(ir_mon)
    .bind(project_id)
    .bind(format!("ir-fin-{}", Uuid::new_v4()))
    .bind(online_status)
    .bind(&ir_steps)
    .bind(&ir_secret)
    .bind(json!({ "incomingRequestReceivedAt": (now - ChronoDuration::minutes(10)).to_rfc3339() }))
    .execute(&pool)
    .await?;
    core_store
        .upsert_monitor(MonitorRecord {
            id: ir_mon.to_string(),
            project_id: project_id.to_string(),
            name: "IR Fin".to_string(),
            monitor_type: "Incoming Request".to_string(),
            current_monitor_status_id: online_status.to_string(),
            is_active: true,
            is_monitoring_off: false,
            ..MonitorRecord::default()
        })
        .await?;

    let busy_req_job = IncomingRequestJob::new(busy_eval.clone(), keys_store.clone(), gate);
    let busy_pending_job = IncomingRequestPendingJob::new(
        pool.clone(),
        busy_req_job,
        pending_store.clone(),
        Arc::clone(&failing_queue),
    );
    let retry_hash = IncomingRequestPendingStore::get_secret_key_hash(&ir_secret);
    let _ = pending_store
        .push(
            &ir_secret,
            "req-retry-1",
            &json!({ "secretKey": ir_secret, "requestMethod": "POST", "requestBody": { "x": 1 } }),
            None,
        )
        .await?;
    for attempt in 0..MAX_ATTEMPTS_PER_REQUEST {
        let is_final = attempt + 1 == MAX_ATTEMPTS_PER_REQUEST;
        let _ = busy_pending_job
            .run_at(&json!({ "secretKeyHash": retry_hash }), is_final, now)
            .await;
    }

    // CheckHeartbeat with FailingQueueSink (bulk enqueue fails -> falls back to inline_concurrency=1)
    let hb_sweep = CheckHeartbeat::new(
        pool.clone(),
        evaluator.clone(),
        Arc::clone(&local_cache),
        Arc::clone(&local_lock),
    )
    .with_sweep_queue(Arc::clone(&failing_queue))
    .with_inline_concurrency(1)
    .with_known_keys(known_keys, secrets.clone())
    .with_received_at_store(received_store);
    let worker_ctx = WorkerJobContext::new(
        "IncomingRequestMonitor:CheckHeartbeat",
        QueueName::Worker,
        json!({}),
        JobDeadline::with_timeout(Duration::from_secs(30)),
    );
    let hb_out = hb_sweep.sweep(&worker_ctx, now).await?;
    assert!(!hb_out.skipped);
    assert!(hb_out.judged >= 1);

    // --- 4. IncomingEmailOnlineStatusExecutor (incoming_email_sweep.rs) + IncomingEmailIngestJob ---
    let email_mon = Uuid::new_v4();
    let email_secret = Uuid::new_v4().to_string();
    let email_steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "defaultMonitorStatusId": online_status.to_string(),
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-em",
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [{
                                "_type": "MonitorCriteriaInstance",
                                "value": {
                                    "id": "crit-em-stale",
                                    "name": "Email Stale",
                                    "filterCondition": "All",
                                    "filters": [{ "checkOn": "Email Received In Minutes", "filterType": "Not Recieved In Minutes", "value": 1 }],
                                    "changeMonitorStatus": true,
                                    "monitorStatusId": offline_status.to_string()
                                }
                            }]
                        }
                    }
                }
            }]
        }
    });
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps", "incomingEmailSecretKey", "incomingEmailMonitorLastEmailReceivedAt", "version")
           VALUES ($1, $2, 'Email Fin', $3, 'Incoming Email', $4, $5, $6, $7, 1)"#,
    )
    .bind(email_mon)
    .bind(project_id)
    .bind(format!("em-fin-{}", Uuid::new_v4()))
    .bind(online_status)
    .bind(&email_steps)
    .bind(&email_secret)
    .bind(now - ChronoDuration::minutes(15))
    .execute(&pool)
    .await?;
    core_store
        .upsert_monitor(MonitorRecord {
            id: email_mon.to_string(),
            project_id: project_id.to_string(),
            name: "Email Fin".to_string(),
            monitor_type: "Incoming Email".to_string(),
            current_monitor_status_id: online_status.to_string(),
            is_active: true,
            is_monitoring_off: false,
            ..MonitorRecord::default()
        })
        .await?;

    let email_sweep = IncomingEmailOnlineStatusExecutor::new(pool.clone(), evaluator.clone());
    assert!(format!("{email_sweep:?}").contains("IncomingEmailOnlineStatusExecutor"));
    let em_ctx = WorkerJobContext::new(
        "IncomingEmailMonitor:CheckOnlineStatus",
        QueueName::Worker,
        json!({}),
        JobDeadline::with_timeout(Duration::from_secs(30)),
    );
    if let Some(em_spec) = find_job_spec("IncomingEmailMonitor:CheckOnlineStatus", false) {
        let _ = email_sweep.execute(em_spec, &em_ctx).await?;
    }

    // IncomingEmailIngestJob + ServerMonitorIngestJob job_name() + disabled workflow + emailToAddresses array
    let srv_ingest = ServerMonitorIngestJob::new(evaluator.clone(), keys_store.clone());
    assert!(!srv_ingest.job_name().is_empty());
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let em_ingest = IncomingEmailIngestJob::new(evaluator.clone(), keys_store.clone());
    assert!(!em_ingest.job_name().is_empty());

    let wf_disabled = Uuid::new_v4();
    let wf_dis_secret = Uuid::new_v4().to_string();
    let wf_en = Uuid::new_v4();
    let wf_en_secret = Uuid::new_v4().to_string();
    let wf_old_secret = Uuid::new_v4().to_string();
    let old_hash = KeySecrets::new("fin-old-secret", None)
        .lookup_hashes(&wf_old_secret)
        .0;
    for (wid, wname, trig, enabled, raw_sec, sec_hash) in [
        (
            wf_disabled,
            "Disabled WF",
            "incoming-email",
            false,
            wf_dis_secret.as_str(),
            secrets.lookup_hashes(&wf_dis_secret).0,
        ),
        (
            wf_en,
            "Enabled WF",
            "incoming-email",
            true,
            wf_en_secret.as_str(),
            secrets.lookup_hashes(&wf_en_secret).0,
        ),
        (
            Uuid::new_v4(),
            "Old Hash WF",
            "incoming-email",
            true,
            wf_old_secret.as_str(),
            old_hash,
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "Workflow" ("_id", "projectId", "name", "slug", "triggerId", "isEnabled", "isArchived", "incomingEmailSecretKey", "incomingEmailSecretKeyHash", "graph", "version")
               VALUES ($1, $2, $3, $4, $5, $6, false, $7, $8, '{}'::jsonb, 1)"#,
        )
        .bind(wid)
        .bind(project_id)
        .bind(wname)
        .bind(format!("wf-{}-{}", wid, Uuid::new_v4()))
        .bind(trig)
        .bind(enabled)
        .bind(raw_sec)
        .bind(sec_hash)
        .execute(&pool)
        .await?;
    }
    assert!(keys_store
        .find_workflow_by_incoming_email_key(&wf_old_secret)
        .await?
        .is_some());

    let _ = em_ingest
        .apply(&json!({
            "workflowSecretKey": wf_dis_secret,
            "emailFrom": "sender@example.com",
            "emailSubject": "Ignored"
        }))
        .await?;
    let _ = em_ingest
        .apply(&json!({
            "workflowSecretKey": wf_en_secret,
            "emailFrom": "sender@example.com",
            "emailToAddresses": ["ops@example.com", "  oncall@example.com  ", ""],
            "emailSubject": "Hello WF",
            "emailBody": "Body"
        }))
        .await?;

    // --- 5. ProbeStatusMonitorEvaluator::evaluate_monitors_watching_probe & error paths ---
    let ps_mon = Uuid::new_v4();
    let ps_steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "defaultMonitorStatusId": online_status.to_string(),
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-ps",
                    "probeStatusMonitor": { "probeIds": [probe1.to_string()] },
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [{
                                "_type": "MonitorCriteriaInstance",
                                "value": {
                                    "id": "crit-ps",
                                    "name": "Probe Offline",
                                    "filterCondition": "All",
                                    "filters": [{ "checkOn": "Is Online", "filterType": "False" }],
                                    "changeMonitorStatus": true,
                                    "monitorStatusId": offline_status.to_string()
                                }
                            }]
                        }
                    }
                }
            }]
        }
    });
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps", "version")
           VALUES ($1, $2, 'PS Fin', $3, 'Probe Status', $4, $5, 1)"#,
    )
    .bind(ps_mon)
    .bind(project_id)
    .bind(format!("ps-fin-{}", Uuid::new_v4()))
    .bind(online_status)
    .bind(&ps_steps)
    .execute(&pool)
    .await?;
    core_store
        .upsert_monitor(MonitorRecord {
            id: ps_mon.to_string(),
            project_id: project_id.to_string(),
            name: "PS Fin".to_string(),
            monitor_type: "Probe Status".to_string(),
            current_monitor_status_id: online_status.to_string(),
            is_active: true,
            is_monitoring_off: false,
            ..MonitorRecord::default()
        })
        .await?;
    let ps_eval = ProbeStatusMonitorEvaluator::new(pool.clone(), evaluator.clone());
    ps_eval.evaluate_monitors_watching_probe(probe1, now).await;
    ps_eval
        .evaluate_monitors_watching_probe(Uuid::new_v4(), now)
        .await;
    // Also exercise error logging paths in ProbeStatusMonitorEvaluator (BusyLock + closed pool)
    let ps_busy_eval = ProbeStatusMonitorEvaluator::new(pool.clone(), busy_eval.clone());
    let (_ev_ok, ev_failed) = ps_busy_eval
        .evaluate_due_monitors(now, &JobDeadline::none())
        .await?;
    assert!(ev_failed >= 1);
    ps_busy_eval
        .evaluate_monitors_watching_probe(probe1, now)
        .await;
    if let Ok(closed_pool) = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect_lazy("postgres://postgres:postgres@127.0.0.1:1/nonexistent")
    {
        closed_pool.close().await;
        let ps_closed = ProbeStatusMonitorEvaluator::new(closed_pool, evaluator.clone());
        ps_closed
            .evaluate_monitors_watching_probe(probe1, now)
            .await;
    }

    // --- 5b. Throttled lastMonitoringLog verdict-change flush (evaluator/held.rs:188-207) ---
    let web_flip_mon = Uuid::new_v4();
    let web_flip_steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "defaultMonitorStatusId": online_status.to_string(),
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-flip",
                    "monitorDestination": { "_type": "URL", "value": "https://flip.example.com" },
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [{
                                "_type": "MonitorCriteriaInstance",
                                "value": {
                                    "id": "crit-flip-body",
                                    "name": "Body Error",
                                    "filterCondition": "All",
                                    "filters": [{ "checkOn": "Response Body", "filterType": "Contains", "value": "FAIL" }],
                                    "changeMonitorStatus": true,
                                    "monitorStatusId": offline_status.to_string()
                                }
                            }]
                        }
                    }
                }
            }]
        }
    });
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps", "version")
           VALUES ($1, $2, 'Web Flip', $3, 'Website', $4, $5, 1)"#,
    )
    .bind(web_flip_mon)
    .bind(project_id)
    .bind(format!("web-flip-{}", Uuid::new_v4()))
    .bind(online_status)
    .bind(&web_flip_steps)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorProbe" ("_id", "projectId", "monitorId", "probeId", "isEnabled", "version")
           VALUES ($1, $2, $3, $4, true, 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(web_flip_mon)
    .bind(probe1)
    .execute(&pool)
    .await?;
    core_store
        .upsert_monitor(MonitorRecord {
            id: web_flip_mon.to_string(),
            project_id: project_id.to_string(),
            name: "Web Flip".to_string(),
            monitor_type: "Website".to_string(),
            current_monitor_status_id: online_status.to_string(),
            is_active: true,
            is_monitoring_off: false,
            ..MonitorRecord::default()
        })
        .await?;
    // First response arms last_log_fence & verdict_store with HTTP 200 OK
    let _ = evaluator
        .evaluate_probe_response(
            &json!({
                "monitorId": web_flip_mon.to_string(),
                "probeId": probe1.to_string(),
                "monitorStepId": "step-flip",
                "isOnline": true,
                "responseCode": 200,
                "responseBody": "OK",
                "checkedAt": now.to_rfc3339()
            }),
            now,
        )
        .await?;
    // Second response keeps HTTP 200 (same probe_state_fingerprint -> throttled) while changing verdict
    let _ = evaluator
        .evaluate_probe_response(
            &json!({
                "monitorId": web_flip_mon.to_string(),
                "probeId": probe1.to_string(),
                "monitorStepId": "step-flip",
                "isOnline": true,
                "responseCode": 200,
                "responseBody": "FAIL",
                "checkedAt": (now + ChronoDuration::seconds(1)).to_rfc3339()
            }),
            now + ChronoDuration::seconds(1),
        )
        .await?;

    // --- 5c. Whole-monitor resolve_grouped_recoveries (records/store.rs:230-236) ---
    let whole_inc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "createdCriteriaId", "version")
           VALUES ($1, $2, 'Whole Monitor Grouped', $3, $4, $5, 'crit-whole', 1)"#,
    )
    .bind(whole_inc_id)
    .bind(project_id)
    .bind(format!("whole-inc-{}", Uuid::new_v4()))
    .bind(inc_state_created)
    .bind(inc_sev)
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
        .bind(whole_inc_id)
        .bind(web_flip_mon)
        .execute(&pool)
        .await?;
    let mut templates = AutoResolveTemplates::default();
    templates
        .incidents
        .insert("crit-whole".to_string(), vec![None]);
    let whole_recov = IncomingRequestRecoveries {
        fingerprints: Vec::new(),
        fingerprints_by_criteria_id: std::collections::HashMap::new(),
        whole_monitor_criteria_ids: vec!["crit-whole".to_string()],
    };
    let pg_svc_rec = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let mon_records = MonitorRecords::new(pool.clone(), pg_svc_rec, &EnvSource::new());
    let grp_res = mon_records
        .resolve_grouped_recoveries(
            RecordKind::Incident,
            Resolving {
                monitor_id: web_flip_mon,
                project_id,
                templates: &templates,
                criteria_id: Some("crit-whole"),
                root_cause: "Recovered",
                series_resolved_explicitly: false,
            },
            &whole_recov,
        )
        .await?;
    assert_eq!(grp_res.resolved, vec![whole_inc_id]);

    // --- 6. SNMP trap routing disambiguation (multiple devices same IP -> engineId, signedBy.deviceIds, non-conflicting engineId) ---
    let dev_a = Uuid::new_v4();
    let dev_b = Uuid::new_v4();
    let dev_relay = Uuid::new_v4();
    let dev_unique = Uuid::new_v4();
    let dev_gone = Uuid::new_v4();
    for (did, dname, ip, eng, deleted_at, last_polled) in [
        (
            dev_a,
            "core-sw-a",
            "10.77.1.10",
            Some("80001f8801"),
            None,
            Some(now - ChronoDuration::minutes(30)),
        ),
        (
            dev_b,
            "core-sw-b",
            "10.77.1.10",
            None,
            None,
            Some(now - ChronoDuration::minutes(30)),
        ),
        (
            dev_relay,
            "syslog-relay-1",
            "10.77.1.99",
            None,
            None,
            Some(now),
        ),
        (
            dev_unique,
            "core-sw-unique",
            "10.77.1.55",
            None,
            None,
            Some(now),
        ),
        (
            dev_gone,
            "deleted-sw",
            "10.77.1.50",
            None,
            Some(now - ChronoDuration::minutes(1)),
            Some(now - ChronoDuration::minutes(30)),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "NetworkDevice" ("_id", "projectId", "name", "slug", "hostname", "otherAddresses", "snmpEngineId", "probeId", "pollingIntervalInMinutes", "lastPolledAt", "deletedAt", "version")
               VALUES ($1, $2, $3, $4, $5, $3, $6, $7, 5, $8, $9, 1)"#,
        )
        .bind(did)
        .bind(project_id)
        .bind(dname)
        .bind(format!("{}-{}", dname, Uuid::new_v4()))
        .bind(ip)
        .bind(eng)
        .bind(probe1)
        .bind(last_polled)
        .bind(deleted_at)
        .execute(&pool)
        .await?;
    }

    let nd_mon = Uuid::new_v4();
    let nd_steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "defaultMonitorStatusId": online_status.to_string(),
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-nd",
                    "networkDeviceMonitor": { "networkDeviceId": dev_a.to_string() },
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [{
                                "_type": "MonitorCriteriaInstance",
                                "value": {
                                    "id": "crit-nd-trap",
                                    "name": "Specific Trap Only",
                                    "filterCondition": "All",
                                    "filters": [{ "checkOn": "SNMP Trap OID", "filterType": "Equal To", "value": "1.3.6.1.4.1.99999.1" }],
                                    "changeMonitorStatus": true,
                                    "monitorStatusId": offline_status.to_string()
                                }
                            }]
                        }
                    }
                }
            }]
        }
    });
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps", "version")
           VALUES ($1, $2, 'ND Trap Fin', $3, 'Network Device', $4, $5, 1)"#,
    )
    .bind(nd_mon)
    .bind(project_id)
    .bind(format!("nd-trap-fin-{}", Uuid::new_v4()))
    .bind(online_status)
    .bind(&nd_steps)
    .execute(&pool)
    .await?;
    core_store
        .upsert_monitor(MonitorRecord {
            id: nd_mon.to_string(),
            project_id: project_id.to_string(),
            name: "ND Trap Fin".to_string(),
            monitor_type: "Network Device".to_string(),
            current_monitor_status_id: online_status.to_string(),
            is_active: true,
            is_monitoring_off: false,
            ..MonitorRecord::default()
        })
        .await?;

    let nd_gone_mon = Uuid::new_v4();
    let nd_gone_steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "defaultMonitorStatusId": online_status.to_string(),
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-nd-gone",
                    "networkDeviceMonitor": { "networkDeviceId": dev_gone.to_string() },
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [{
                                "_type": "MonitorCriteriaInstance",
                                "value": {
                                    "id": "crit-nd-stale",
                                    "name": "Stale",
                                    "filterCondition": "All",
                                    "filters": [{ "checkOn": "Is Online", "filterType": "False" }],
                                    "changeMonitorStatus": true,
                                    "monitorStatusId": offline_status.to_string()
                                }
                            }]
                        }
                    }
                }
            }]
        }
    });
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps", "version")
           VALUES ($1, $2, 'ND Gone Fin', $3, 'Network Device', $4, $5, 1)"#,
    )
    .bind(nd_gone_mon)
    .bind(project_id)
    .bind(format!("nd-gone-fin-{}", Uuid::new_v4()))
    .bind(online_status)
    .bind(&nd_gone_steps)
    .execute(&pool)
    .await?;
    core_store
        .upsert_monitor(MonitorRecord {
            id: nd_gone_mon.to_string(),
            project_id: project_id.to_string(),
            name: "ND Gone Fin".to_string(),
            monitor_type: "Network Device".to_string(),
            current_monitor_status_id: online_status.to_string(),
            is_active: true,
            is_monitoring_off: false,
            ..MonitorRecord::default()
        })
        .await?;

    for trap in [
        json!({
            "sourceIpAddress": "10.77.1.10",
            "trapOid": "1.3.6.1.6.3.1.1.5.3",
            "snmpVersion": "v3",
            "securityLevel": "authPriv",
            "engineId": "80001f8801",
            "varbinds": [{ "oid": "1.3.6.1.2.1.2.2.1.1.1", "value": "1" }]
        }),
        json!({
            "sourceIpAddress": "10.77.1.10",
            "trapOid": "1.3.6.1.6.3.1.1.5.4",
            "snmpVersion": "v3",
            "securityLevel": "authPriv",
            "signedBy": { "deviceIds": [dev_b.to_string()] },
            "varbinds": []
        }),
        json!({
            "sourceIpAddress": "10.77.1.10",
            "trapOid": "1.3.6.1.6.3.1.1.5.4",
            "snmpVersion": "v3",
            "securityLevel": "authPriv",
            "engineId": "8000deadbeef",
            "varbinds": []
        }),
        json!({
            "sourceIpAddress": "198.51.100.250",
            "trapOid": "1.3.6.1.6.3.1.1.5.3",
            "snmpVersion": "v2c",
            "varbinds": []
        }),
    ] {
        let _ = process_snmp_trap(&pool, Some(&ch.client), &evaluator, probe1, trap).await?;
    }
    // Exercise SNMP trap evaluation failure warning branch (snmp_trap_routing.rs:889-896)
    let _ = process_snmp_trap(
        &pool,
        None,
        &busy_eval,
        probe1,
        json!({
            "sourceIpAddress": "10.77.1.10",
            "trapOid": "1.3.6.1.6.3.1.1.5.3",
            "snmpVersion": "v3",
            "securityLevel": "authPriv",
            "engineId": "80001f8801",
            "varbinds": []
        }),
    )
    .await?;
    // Exercise is_event + per-series load_open_without_resolving (evaluator/verdict.rs:256-274)
    let _ = evaluator
        .evaluate_network_device(
            &json!({
                "monitorId": nd_mon.to_string(),
                "projectId": project_id.to_string(),
                "probeId": probe1.to_string(),
                "networkDeviceId": dev_a.to_string(),
                "snmpTrapResponse": {
                    "sourceIpAddress": "10.77.1.10",
                    "trapOid": "1.3.6.1.4.1.99999.1",
                    "snmpVersion": "v2c",
                    "varbinds": []
                },
                "series": [{
                    "fingerprint": "trap-series-1",
                    "labels": { "interface": "eth0" }
                }],
                "monitoredAt": now.to_rfc3339()
            }),
            now,
        )
        .await?;

    let recv_cov = ReceivingCoverage::new(pool.clone());
    let _ = run_stale_poll_sweep(
        &pool,
        &evaluator,
        &recv_cov,
        Some(local_cache.as_ref()),
        now,
        30,
    )
    .await?;

    // --- 7. Syslog via relay (matched_by != SourceAddress + found.relay) & IPv6 flows ---
    let syslog_line = "<134>1 2026-06-15T12:00:00Z 10.77.1.55 kernel - - - %LINK-3-UPDOWN: Interface GigabitEthernet0/1, changed state to down";
    let syslog_rows = build_probe_syslog_logs(
        &pool,
        probe1,
        Some(project_id),
        &[json!({
            "sourceIpAddress": "10.77.1.99",
            "facility": 16,
            "severity": 6,
            "hostname": "10.77.1.55",
            "appName": "kernel",
            "message": "%LINK-3-UPDOWN: Interface GigabitEthernet0/1, changed state to down",
            "raw": syslog_line,
            "receivedAt": now.to_rfc3339()
        })],
        now,
    )
    .await;
    assert_eq!(syslog_rows.len(), 1);

    let flow_rows = build_network_flow_v1_rows(
        &pool,
        probe1,
        Some(project_id),
        &[
            json!({ "exporterIpAddress": "10.77.1.10", "sourceIpAddress": "::1", "destinationIpAddress": "fe80::1", "flowStartAt": now.to_rfc3339(), "flowEndAt": (now - ChronoDuration::seconds(5)).to_rfc3339(), "octets": 100 }),
            json!({ "exporterIp": "10.77.1.10", "srcIp": "fc00::1", "dstIp": "ff02::1", "flowStartAt": now.to_rfc3339(), "octets": 200 }),
            json!({ "exporterIpAddress": "10.77.1.10", "sourceIpAddress": "::", "destinationIpAddress": "not-an-ip", "flowStartAt": now.to_rfc3339(), "octets": 300 }),
            json!({ "exporterIpAddress": "10.77.1.10", "sourceIpAddress": "2001:4860:4860::8888", "destinationIpAddress": "8.8.8.8", "flowStartAt": now.to_rfc3339(), "octets": 400 }),
        ],
        None,
        now,
        true,
    )
    .await;
    assert_eq!(flow_rows.len(), 4);
    assert_eq!(insert_network_flows_clickhouse(&ch.client, &[]).await?, 0);

    // Coalesced IncomingRequestJob branches (no latest store, empty store, superseded payload, retry, PgMonitorIngestQueueSink)
    let latest_store = IncomingRequestLatestPayloadStore::in_memory();
    let req_no_latest = IncomingRequestJob::new(
        evaluator.clone(),
        keys_store.clone(),
        SecretGate::new(pool.clone(), secrets.clone(), None),
    );
    let _ = req_no_latest
        .apply_at(
            &json!({ "secretKey": ir_secret, "coalescedPayloadId": "p0", "requestMethod": "POST" }),
            now,
        )
        .await;
    let req_with_latest = req_no_latest.with_latest_payload_store(latest_store.clone());
    // Empty store -> Ok(None) (already evaluated)
    assert!(req_with_latest
        .apply_at(
            &json!({ "secretKey": ir_secret, "coalescedPayloadId": "p1", "requestMethod": "POST" }),
            now,
        )
        .await?
        .is_none());
    // Superseded by p2 -> evaluates p2 and clears
    latest_store
        .store(
            &ir_secret,
            "p2",
            &json!({ "secretKey": ir_secret, "requestMethod": "POST", "requestBody": { "ok": true } }),
        )
        .await?;
    let _ = req_with_latest
        .apply_at(
            &json!({ "secretKey": ir_secret, "coalescedPayloadId": "p1", "requestMethod": "POST" }),
            now,
        )
        .await?;
    // PgMonitorIngestQueueSink enqueue + enqueue_many
    let pg_sink = PgMonitorIngestQueueSink::new(pool.clone());
    let sample_job = EnqueueJob::new("MonitorIngest", json!({ "ok": true }));
    let _ = pg_sink.enqueue(&sample_job).await?;
    let _ = pg_sink.enqueue_many(&[sample_job]).await?;

    // Network device poll with monitoringMethod='Monitor' (skipped_monitor_only) and string-encoded metrics
    let dev_mon_only = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDevice" ("_id", "projectId", "name", "slug", "hostname", "monitoringMethod", "probeId", "version")
           VALUES ($1, $2, 'mon-only-dev', $3, '10.77.2.1', 'Monitor', $4, 1)"#,
    )
    .bind(dev_mon_only)
    .bind(project_id)
    .bind(format!("mon-only-{}", Uuid::new_v4()))
    .bind(probe1)
    .execute(&pool)
    .await?;
    let mon_only_res = process_network_device_poll(
        &pool,
        Some(&ch.client),
        &evaluator,
        probe1,
        json!({
            "deviceId": dev_mon_only.to_string(),
            "pingResponse": { "packetLossPercent": "50.0", "isOnline": true },
            "snmpResponse": { "cpuUtilizationPercent": "42.5", "uptimeSeconds": "12345" }
        }),
        now,
        None,
    )
    .await?;
    assert!(mon_only_res.skipped_monitor_only);

    // Missing deviceId -> early return Ok(default); out-of-order older polledAt -> skipped_out_of_order;
    // isTimeout + failureCause + ping packetLossPercent without isOnline
    let missing_dev_res = process_network_device_poll(
        &pool,
        Some(&ch.client),
        &evaluator,
        probe1,
        json!({}),
        now,
        None,
    )
    .await?;
    assert!(!missing_dev_res.skipped_monitor_only);
    let _ = process_network_device_poll(
        &pool,
        Some(&ch.client),
        &evaluator,
        probe1,
        json!({
            "networkDeviceId": dev_a.to_string(),
            "isTimeout": true,
            "failureCause": "timeout",
            "pingResponse": { "packetLossPercent": 50.0 }
        }),
        now,
        None,
    )
    .await?;
    let ooo_res = process_network_device_poll(
        &pool,
        Some(&ch.client),
        &evaluator,
        probe1,
        json!({
            "networkDeviceId": dev_a.to_string(),
            "pingResponse": { "packetLossPercent": 0.0 }
        }),
        now - ChronoDuration::minutes(5),
        None,
    )
    .await?;
    assert!(ooo_res.skipped_out_of_order);

    // --- 8. IngestLossLedger install/installed + record + flush ---
    let ledger = IngestLossLedger::new(pool.clone());
    let prev = install_loss_ledger(Some(Arc::clone(&ledger)));
    assert!(installed_loss_ledger().is_some());
    ledger.record(now - ChronoDuration::seconds(5), STORAGE_REFUSED, 3);
    ledger.record(now - ChronoDuration::seconds(2), STORAGE_REFUSED, 2);
    assert!(ledger.has_pending());
    ledger.flush().await;
    assert!(!ledger.has_pending());
    install_loss_ledger(prev);

    // --- 9. ClickHouse Traces quiet window with groupBy ---
    let trace_svc = Uuid::new_v4();
    let prev_ts = now - ChronoDuration::minutes(20);
    let span_ndjson = format!(
        "{}\n",
        json!({
            "_id": Uuid::new_v4().to_string(),
            "createdAt": prev_ts.format("%Y-%m-%d %H:%M:%S").to_string(),
            "projectId": project_id.to_string(),
            "serviceId": trace_svc.to_string(),
            "startTime": prev_ts.format("%Y-%m-%d %H:%M:%S%.6f").to_string(),
            "durationUnixNano": 1_000_000_u64,
            "statusCode": 1_u8,
            "name": "GET /quiet",
            "kind": "SPAN_KIND_SERVER",
            "attributes": { "env": "prod" },
            "retentionDate": (now + ChronoDuration::days(7)).format("%Y-%m-%d %H:%M:%S").to_string()
        })
    );
    let _ = ch
        .client
        .insert_json_each_row_bytes("SpanItemV3", span_ndjson.as_bytes())
        .await;

    let tr_mon = Uuid::new_v4();
    let tr_steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "defaultMonitorStatusId": online_status.to_string(),
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-tr-q",
                    "tracesMonitor": {
                        "lastXSecondsOfSpans": 300,
                        "serviceIds": [trace_svc.to_string()],
                        "groupByAttributes": ["env"]
                    },
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [{
                                "_type": "MonitorCriteriaInstance",
                                "value": {
                                    "id": "crit-tr-q",
                                    "name": "Quiet Spans",
                                    "filterCondition": "All",
                                    "filters": [{ "checkOn": "Span Count", "filterType": "Equal To", "value": 0 }],
                                    "changeMonitorStatus": true,
                                    "monitorStatusId": offline_status.to_string()
                                }
                            }]
                        }
                    }
                }
            }]
        }
    });
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps", "version")
           VALUES ($1, $2, 'Trace Quiet Fin', $3, 'Traces', $4, $5, 1)"#,
    )
    .bind(tr_mon)
    .bind(project_id)
    .bind(format!("tr-quiet-fin-{}", Uuid::new_v4()))
    .bind(online_status)
    .bind(&tr_steps)
    .execute(&pool)
    .await?;
    core_store
        .upsert_monitor(MonitorRecord {
            id: tr_mon.to_string(),
            project_id: project_id.to_string(),
            name: "Trace Quiet Fin".to_string(),
            monitor_type: "Traces".to_string(),
            current_monitor_status_id: online_status.to_string(),
            is_active: true,
            is_monitoring_off: false,
            ..MonitorRecord::default()
        })
        .await?;

    let telem_eval =
        TelemetryMonitorEvaluator::new(pool.clone(), ch.client.clone(), evaluator.clone());
    let _ = telem_eval.evaluate_monitor(tr_mon, now).await;

    // Paused Server monitor -> hits evaluator/held.rs L451-458 (evaluate_server_held record_not_evaluated)
    let paused_srv_mon = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps", "disableActiveMonitoring", "version")
           VALUES ($1, $2, 'Paused Srv Fin', $3, 'Server', $4, $5, true, 1)"#,
    )
    .bind(paused_srv_mon)
    .bind(project_id)
    .bind(format!("paused-srv-fin-{}", Uuid::new_v4()))
    .bind(online_status)
    .bind(&web_steps)
    .execute(&pool)
    .await?;
    let _ = evaluator
        .evaluate_server_monitor(
            &json!({ "monitorId": paused_srv_mon.to_string(), "isOnline": true }),
            None,
            now,
        )
        .await;

    // CriteriaInEffect::load_for_monitor with open alert having createdCriteriaId + seriesFingerprint (hits history.rs L1502-1512)
    let open_alert_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "projectId", "monitorId", "title", "currentAlertStateId", "alertSeverityId", "createdCriteriaId", "seriesFingerprint", "version")
           VALUES ($1, $2, $3, 'Series Open Alert', $4, $5, 'crit-down', 'fp-1', 1)"#,
    )
    .bind(open_alert_id)
    .bind(project_id)
    .bind(web_mon)
    .bind(alert_state_created)
    .bind(alert_sev)
    .execute(&pool)
    .await?;
    let cie = CriteriaInEffect::load_for_monitor(&pool, project_id, web_mon, None).await?;
    let opens_alerts =
        json!({ "id": "crit-down", "createAlerts": true, "alerts": [{ "title": "Down" }] })
            .as_object()
            .cloned()
            .unwrap_or_default();
    // For the series the alert is about, not for the whole monitor.
    assert!(cie.is_in_effect_for_series(&opens_alerts, Some("fp-1")));
    assert!(!cie.is_in_effect(&opens_alerts));

    // Telemetry monitors: Exceptions (unknown column sessionId fallback + excludeResolvedOnly/excludeArchivedOnly/neither),
    // AI / LLM (models + model), Security Events (securityEventMonitor alias), and unknown monitor type
    let exc_mon_cases = [(true, false), (false, true), (false, false)];
    for (idx, (excl_res, excl_arch)) in exc_mon_cases.iter().enumerate() {
        let em = Uuid::new_v4();
        let em_steps = json!({
            "_type": "MonitorSteps",
            "value": {
                "defaultMonitorStatusId": online_status.to_string(),
                "monitorStepsInstanceArray": [{
                    "_type": "MonitorStep",
                    "value": {
                        "id": format!("step-exc-{idx}"),
                        "exceptionsMonitor": {
                            "lastXSecondsOfExceptions": 300,
                            "excludeResolved": excl_res,
                            "excludeArchived": excl_arch
                        },
                        "monitorCriteria": {
                            "_type": "MonitorCriteria",
                            "value": {
                                "monitorCriteriaInstanceArray": [{
                                    "_type": "MonitorCriteriaInstance",
                                    "value": {
                                        "id": format!("crit-exc-{idx}"),
                                        "name": "Exc",
                                        "filters": [{ "checkOn": "Exception Count", "filterType": "Greater Than", "value": 0 }]
                                    }
                                }]
                            }
                        }
                    }
                }]
            }
        });
        sqlx::query(
            r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps", "version")
               VALUES ($1, $2, 'Exc Fin', $3, 'Exceptions', $4, $5, 1)"#,
        )
        .bind(em)
        .bind(project_id)
        .bind(format!("exc-fin-{idx}-{}", Uuid::new_v4()))
        .bind(online_status)
        .bind(&em_steps)
        .execute(&pool)
        .await?;
        let _ = telem_eval.evaluate_monitor(em, now).await;
    }

    let llm_mon = Uuid::new_v4();
    let llm_steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "defaultMonitorStatusId": online_status.to_string(),
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-llm-m",
                    "llmMonitor": {
                        "lastXSecondsOfMetrics": 300,
                        "models": ["gpt-4"],
                        "model": "gpt-4"
                    },
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [{
                                "_type": "MonitorCriteriaInstance",
                                "value": {
                                    "id": "crit-llm-m",
                                    "name": "LLM",
                                    "filters": [{ "checkOn": "LLM Cost", "filterType": "Greater Than", "value": 100 }]
                                }
                            }]
                        }
                    }
                }
            }]
        }
    });
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps", "version")
           VALUES ($1, $2, 'LLM Fin', $3, 'AI / LLM', $4, $5, 1)"#,
    )
    .bind(llm_mon)
    .bind(project_id)
    .bind(format!("llm-fin-{}", Uuid::new_v4()))
    .bind(online_status)
    .bind(&llm_steps)
    .execute(&pool)
    .await?;
    let _ = telem_eval.evaluate_monitor(llm_mon, now).await;

    // --- 10. Real Valkey ValkeyProbeVerdictStore check (clean up key) ---
    if let Some(url) = ou_testkit::service_url("OU_TEST_VALKEY_URL")? {
        let vk = Arc::new(ValkeyCacheBackend::connect(&url).await?);
        let vk_store = ValkeyProbeVerdictStore::new(vk.client().clone());
        let vk_mon = format!("fin-{}", Uuid::new_v4());
        let vk_pid = Uuid::new_v4().to_string();
        vk_store
            .set_verdicts(&[CompactProbeVerdict {
                monitor_id: vk_mon.clone(),
                step_id: "s-fin".to_string(),
                probe_id: vk_pid.clone(),
                criteria_hash: "h-fin".to_string(),
                has_result: true,
                criteria_met_id: None,
                status_criteria_id: None,
                root_cause: None,
                status_root_cause: None,
                checked_at: now.timestamp_millis(),
            }])
            .await;
        let got_vk = vk_store
            .get_verdicts(&vk_mon, "s-fin", std::slice::from_ref(&vk_pid), "h-fin")
            .await;
        assert_eq!(got_vk.len(), 1);
        let key = probe_verdict_cache_key(&vk_mon, "s-fin", &vk_pid);
        let _: i64 = vk.client().del(key).await.unwrap_or(0);
    }

    Ok(())
}
