//! Precision behavioral & coverage tests for `ou-monitor` Batch M5:
//! - `js_expression.rs` (regex literals, templates, block comments, string escapes, truthiness)
//! - `metric_formula.rs` (scientific notation, constants, grouped alignment, PromQL escapes/unary/service_ids)
//! - `criteria/per_series.rs` (inactive activeHours across all 4 modes, wildcard interfaces, object tables)
//! - `incoming_request_stores.rs` (in-memory & live Valkey for all 3 stores + Debug + limit skips + cleanup)
//! - `evaluator/{verdict,mod,held,helpers}.rs` (`openForEveryEmail` open/dedup/thread/auto-reply,
//!   `evaluate_monitor_test_response`, `ProbeResultOrderTracker`, `record_not_evaluated`, `with_last_log_fence`,
//!   `with_cache`, `hide_monitor_test_secret_values`)
//! - `records/{store,formatting}.rs` (`resolve_open_per_series`, `resolve_grouped_recoveries`,
//!   `resolve_network_device_owners`, archived on-call policy, email attachments/headers formatting)
//! - `network_device_walk.rs` (2nd walk updating existing `NetworkInterface` rows & hydrating interfaces)
//! - `snmp_trap_routing.rs` (DNS cache resolution, `snmpEngineId` matching, standard trap OIDs, step fallback)
//! - `infra_scoping.rs` (live PG resource tables + `SecurityWatchlist` IPv4/IPv6 CIDR/wildcard/exact + 5-week baseline)
//! - `probe_store/tests_and_scheduling.rs` (`claim_monitor_tests_for_request` + `ProbePendingWorkHints` + monitor secrets)
//! - `telemetry_monitor/{mod,metric_queries}.rs` (`pool()`, `Debug`, deferred receiving coverage, LLM model filter, baseline unit scaling)

use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, TimeZone, Utc};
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
use ou_monitor::criteria::{judge_step_async, AsyncJudgeContext, JudgedMonitor};
use ou_monitor::criteria_types::monitor_type;
use ou_monitor::evaluator::{
    CoreStatusWriter, NotEvaluatedRecord, PgMonitorEvaluator, ProbeResultOrderTracker,
};
use ou_monitor::evidence_redaction::{
    redact_for_persistence, strip_agent_credentials, to_stored_check,
};
use ou_monitor::grouping::{
    decide_for_matched_criteria, GroupingDecision, IncomingRequestRecoveries,
};
use ou_monitor::history::CriteriaInEffect;
use ou_monitor::incoming_request_stores::{
    IncomingRequestLatestPayloadStore, IncomingRequestPendingStore, IncomingRequestReceivedAtStore,
    PendingRequestLimits,
};
use ou_monitor::infra_scoping::{
    compile_security_watchlist_clauses, fetch_metric_anomaly_baseline, resolve_infra_scope,
};
use ou_monitor::js_expression::{
    build_expression_storage_map, describe_met_expression, evaluate_javascript_expression,
};
use ou_monitor::metric_formula::{
    evaluate_metric_formula, evaluate_promql_query, MetricPoint, NamedMetricSeries,
};
use ou_monitor::monitor_keys::{KeySecrets, MonitorKeyColumn, PauseReason, PresentedKey};
use ou_monitor::monitor_log::{ClickHouseMonitorLogWriter, ProbeLastLogWriteFence};
use ou_monitor::monitor_metrics::{serialize_metric_points_ndjson, MonitorMetricPoint};
use ou_monitor::network_device_walk::process_network_device_poll;
use ou_monitor::probe_extras::ProbePendingWorkHints;
use ou_monitor::probe_secrets::monitor_access;
use ou_monitor::probe_store::PgProbeStore;
use ou_monitor::receiving_coverage::ReceivingCoverage;
use ou_monitor::record_text::Json;
use ou_monitor::records::{AutoResolveTemplates, MonitorRecords, RecordKind, Resolving};
use ou_monitor::snmp_trap_routing::process_snmp_trap;
use ou_monitor::telemetry_monitor::TelemetryMonitorEvaluator;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, HashMap, HashSet};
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
// 1. Pure & Valkey: js_expression, metric_formula, per_series inactive/wildcards,
//    evidence_redaction, grouping, incoming_request_stores (Memory + live Valkey)
// ============================================================================

#[tokio::test]
async fn js_expression_formula_per_series_and_valkey_incoming_stores() -> TestResult {
    let monday_noon = Utc
        .with_ymd_and_hms(2026, 6, 15, 12, 0, 0)
        .single()
        .ok_or("ts")?;
    let dummy_pid = Uuid::new_v4();
    let dummy_mid = Uuid::new_v4();

    // --- js_expression: regex literals, char classes, template strings, block comments, escapes ---
    let rich_check = json!({
        "responseCode": 200,
        "responseBody": "line1\nline2\r\0\u{2028}\u{2029}hello/world[abc]foo",
        "responseHeaders": {
            "x-token": "world",
            "x-long": "a".repeat(300)
        }
    });
    for expr in [
        r#"/* block comment */ /hello\/{{responseHeaders.x-token}}\[a-z\]/i.test("hello/world[a-z]")"#,
        r#"`prefix-${1 + 2}-{{responseHeaders.x-token}}` === "prefix-3-world""#,
        r#"{{responseBody}}.includes("line1") && Boolean({{responseStatusCode}}) && !Boolean(0) && !Boolean("") && !Boolean(null) && Boolean([1,2]) && Boolean({a:1})"#,
        r#"/[a-z{{responseHeaders.x-token}}]+/.test("world") && "a\"b\\c" !== """#,
        r#"{{responseHeaders.x-long}}.length === 300"#,
    ] {
        let res = evaluate_javascript_expression("API", &rich_check, expr, true).await;
        assert!(res.is_some(), "expected truthy js expression: {expr}");
    }
    let smap = build_expression_storage_map(
        "Incoming Request",
        &json!({
            "requestBody": r#"{"k":"v"}"#,
            "requestHeaders": { "x-a": "1" },
            "requestQuery": { "q": "2" }
        }),
    );
    let sj: Json = serde_json::from_value(smap)?;
    let _ = describe_met_expression("{{requestBody.k}} == 'v'", &sj, true);
    let _ = build_expression_storage_map(
        "Incoming Email",
        &json!({ "emailSubject": "Hi", "emailBody": "Body" }),
    );
    let _ = build_expression_storage_map("Website", &json!({ "responseCode": 200 }));

    // --- metric_formula: constants, scientific notation, grouped label alignment ---
    let const_pts = evaluate_metric_formula("1.5e-2 + 2E+3 - 10", &[])?;
    assert_eq!(const_pts.len(), 1);
    let ts = monday_noon.to_rfc3339();
    let grouped = vec![
        NamedMetricSeries {
            alias: "a".to_string(),
            is_grouped: true,
            points: vec![
                MetricPoint {
                    timestamp: ts.clone(),
                    value: 10.0,
                    attributes: BTreeMap::from([("host".to_string(), "h1".to_string())]),
                },
                MetricPoint {
                    timestamp: ts.clone(),
                    value: 20.0,
                    attributes: BTreeMap::from([("host".to_string(), "h2".to_string())]),
                },
            ],
        },
        NamedMetricSeries {
            alias: "b".to_string(),
            is_grouped: false,
            points: vec![MetricPoint {
                timestamp: ts,
                value: 2.0,
                attributes: BTreeMap::new(),
            }],
        },
    ];
    let g_out = evaluate_metric_formula("$a / $b + 1e1", &grouped)?;
    assert_eq!(g_out.len(), 2);

    // --- per_series via judge_step_async: skipped_inactive_criteria_result across ALL 4 modes + wildcard interface + object table ---
    let inactive_hours = json!({
        "restrictionType": "Daily",
        "dayRestrictionTimes": { "startTime": "22:00", "endTime": "23:00" }
    });
    let metric_step = obj(json!({
        "id": "s1",
        "monitorCriteria": {
            "value": {
                "monitorCriteriaInstanceArray": [{
                    "value": {
                        "id": "c-inactive",
                        "name": "Night Only",
                        "activeHoursTimezone": "UTC",
                        "activeHours": inactive_hours,
                        "filters": [{ "checkOn": "Metric Value", "filterType": "Greater Than", "value": 1 }]
                    }
                }]
            }
        }
    }));
    let mut iface_step_inactive = metric_step.clone();
    iface_step_inactive["monitorCriteria"]["value"]["monitorCriteriaInstanceArray"][0]["value"]
        ["filters"] = json!([{
        "checkOn": "Interface Operational Status",
        "filterType": "Equal To",
        "value": "down",
        "networkDeviceInterfaceOptions": { "interfaceName": "*" }
    }]);
    let mut iface_step_active = iface_step_inactive.clone();
    iface_step_active["monitorCriteria"]["value"]["monitorCriteriaInstanceArray"][0]["value"]
        .as_object_mut()
        .ok_or("obj")?
        .remove("activeHours");
    let mut table_step_inactive = metric_step.clone();
    table_step_inactive["monitorCriteria"]["value"]["monitorCriteriaInstanceArray"][0]["value"]
        ["filters"] = json!([{
        "checkOn": "SNMP Table",
        "filterType": "Equal To",
        "value": "down",
        "snmpTableOptions": { "tableKey": "ifTable", "column": "status" }
    }]);
    let mut table_step_active = table_step_inactive.clone();
    table_step_active["monitorCriteria"]["value"]["monitorCriteriaInstanceArray"][0]["value"]
        .as_object_mut()
        .ok_or("obj")?
        .remove("activeHours");

    let cie = CriteriaInEffect::default();
    let empty_steps = json!({});

    // Metric per-series inactive criteria
    let ctx_m = AsyncJudgeContext {
        monitor: JudgedMonitor {
            monitor_type: monitor_type::METRICS,
            now: monday_noon,
        },
        project_id: dummy_pid,
        monitor_id: dummy_mid,
        probe_id: None,
        monitoring_interval: None,
        monitor_steps: &empty_steps,
        keep_response_content: true,
        series_reader: None,
        criteria_in_effect: Some(&cie),
        receiving_coverage: None,
    };
    let (_, sum_m) = judge_step_async(
        &ctx_m,
        &metric_step,
        &json!({ "metricResult": [{ "data": [{ "value": 10.0, "attributes": { "host": "h1" } }] }] }),
    )
    .await?;
    assert!(!sum_m.criteria_results.is_empty());

    // Grouped per-series inactive criteria
    let ctx_g = AsyncJudgeContext {
        monitor: JudgedMonitor {
            monitor_type: monitor_type::LOGS,
            now: monday_noon,
        },
        ..ctx_m
    };
    let (_, sum_g) = judge_step_async(
        &ctx_g,
        &metric_step,
        &json!({ "groupedSeries": [{ "fingerprint": "fp1", "labels": { "svc": "api" }, "value": 10.0 }] }),
    )
    .await?;
    assert!(!sum_g.criteria_results.is_empty());

    // Table & Interface per-series (inactive + active + wildcard interface + object-keyed tables)
    let ctx_nd = AsyncJudgeContext {
        monitor: JudgedMonitor {
            monitor_type: monitor_type::NETWORK_DEVICE,
            now: monday_noon,
        },
        ..ctx_m
    };
    let table_payload = json!({
        "snmpResponse": {
            "tables": {
                "ifTable": {
                    "rows": [{ "index": "1", "status": "down" }]
                }
            },
            "interfaces": [{ "name": "eth0", "operStatus": "down", "adminStatus": "up" }]
        }
    });
    let (_, sum_t1) = judge_step_async(&ctx_nd, &table_step_inactive, &table_payload).await?;
    let (_, sum_t2) = judge_step_async(&ctx_nd, &table_step_active, &table_payload).await?;
    assert!(!sum_t1.criteria_results.is_empty() && !sum_t2.criteria_results.is_empty());

    let (_, sum_i1) = judge_step_async(&ctx_nd, &iface_step_inactive, &table_payload).await?;
    let (_, sum_i2) = judge_step_async(&ctx_nd, &iface_step_active, &table_payload).await?;
    assert!(!sum_i1.criteria_results.is_empty() && !sum_i2.criteria_results.is_empty());

    // --- evidence_redaction & grouping extra edge branches ---
    let _ = to_stored_check(
        &json!({
            "responseBody": "body",
            "responseHeaders": { "set-cookie": "s=1", "authorization": "Bearer abc" },
            "customCodeMonitorResponse": { "logMessages": ["m"], "result": { "token": "t" } },
            "syntheticMonitorResponse": [{ "screenshots": { "a": "base64" }, "browserType": "Chrome" }]
        }),
        Some("Synthetic Monitor"),
        Some("https://user:pass@example.com/path?apiKey=123"),
        false,
        true,
    );
    let _ = redact_for_persistence(&json!({
        "items": [{ "apiKey": "x", "nested": { "token": "y", "ok": 1 } }]
    }));
    let _ = strip_agent_credentials(&json!({
        "nested": { "password": "pw", "privateKey": "pk", "keep": "yes" }
    }));
    let no_body_grp = obj(json!({
        "id": "c-nb",
        "incidentGrouping": { "groupByJSONPath": "svc", "recoveryPath": "ok", "recoveryValue": "true" }
    }));
    assert!(matches!(
        decide_for_matched_criteria(&json!({}), &no_body_grp, false),
        GroupingDecision::WholeMonitor {
            root_cause_note: Some(_)
        }
    ));

    // --- incoming_request_stores: InMemory + live Valkey (with full cleanup!) ---
    let limits = PendingRequestLimits {
        max_requests: 3,
        max_bytes: 512,
    };
    let mem_recv = IncomingRequestReceivedAtStore::in_memory();
    let mem_latest = IncomingRequestLatestPayloadStore::in_memory();
    let mem_pend = IncomingRequestPendingStore::in_memory(limits);
    let _ = format!("{mem_recv:?} {mem_latest:?} {mem_pend:?}");

    let sk_mem = format!("cov-m5-mem-{}", Uuid::new_v4().simple());
    let sk_mem_hash = IncomingRequestPendingStore::get_secret_key_hash(&sk_mem);
    let _ = mem_recv.track(Some(&sk_mem), monday_noon).await;
    mem_recv
        .advance_if_tracked(&sk_mem, monday_noon + ChronoDuration::seconds(10))
        .await;
    assert!(mem_recv.is_tracked(&sk_mem).await);
    let _ = mem_recv
        .track_batch(&[(Some(sk_mem.clone()), monday_noon)])
        .await;
    let _ = mem_recv.get_keeping_since(monday_noon).await;

    mem_latest
        .store(&sk_mem, "req-1", &json!({ "ok": true }))
        .await?;
    assert!(mem_latest.get_latest(&sk_mem).await?.is_some());
    assert!(mem_latest.clear_if_unchanged(&sk_mem, "req-1").await);

    let _ = mem_pend
        .push(&sk_mem, "r1", &json!({ "n": 1 }), None)
        .await?;
    let _ = mem_pend
        .push(&sk_mem, "r2", &json!({ "n": 2 }), None)
        .await?;
    let _ = mem_pend
        .push(&sk_mem, "r3", &json!({ "n": 3 }), None)
        .await?;
    let pushed4 = mem_pend
        .push(&sk_mem, "r4", &json!({ "big": "x".repeat(300) }), None)
        .await?;
    assert!(pushed4.skipped >= 1);
    assert!(mem_pend.peek_newest(&sk_mem_hash).await?.is_some());
    assert!(mem_pend.peek_oldest(&sk_mem_hash).await?.is_some());
    let _ = mem_pend.count_failure(&sk_mem_hash, "r1").await?;
    let _ = mem_pend.skip_after_failures(&sk_mem_hash, "r1").await?;
    let skipped_mem = mem_pend.get_skipped(&sk_mem_hash).await?;
    assert!(skipped_mem.has_any());
    let _ = mem_pend
        .acknowledge_skipped(&sk_mem_hash, &skipped_mem)
        .await;
    let _ = mem_pend.remove_through(&sk_mem_hash, "r4").await?;
    let _ = mem_pend.has_pending(&sk_mem_hash).await?;

    // Live Valkey backend if OU_TEST_VALKEY_URL is set
    if let Some(url) = ou_testkit::service_url("OU_TEST_VALKEY_URL")? {
        let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
        let v_recv = IncomingRequestReceivedAtStore::valkey(valkey.client().clone());
        let v_latest = IncomingRequestLatestPayloadStore::valkey(valkey.client().clone());
        let v_pend = IncomingRequestPendingStore::valkey(valkey.client().clone(), limits);
        let _ = format!("{v_recv:?} {v_latest:?} {v_pend:?}");

        let sk_v = format!("cov-m5-vk-{}", Uuid::new_v4().simple());
        let sk_v_hash = IncomingRequestPendingStore::get_secret_key_hash(&sk_v);
        let _ = v_recv.track(Some(&sk_v), monday_noon).await;
        v_recv
            .advance_if_tracked(&sk_v, monday_noon + ChronoDuration::seconds(5))
            .await;
        assert!(v_recv.is_tracked(&sk_v).await);
        let _ = v_recv
            .track_batch(&[(Some(sk_v.clone()), monday_noon)])
            .await;
        let _ = v_recv.get_keeping_since(monday_noon).await;

        v_latest.store(&sk_v, "vr1", &json!({ "ok": true })).await?;
        assert!(v_latest.get_latest(&sk_v).await?.is_some());
        assert!(v_latest.clear_if_unchanged(&sk_v, "vr1").await);

        let _ = v_pend.push(&sk_v, "vr1", &json!({ "n": 1 }), None).await?;
        let _ = v_pend.push(&sk_v, "vr2", &json!({ "n": 2 }), None).await?;
        let _ = v_pend.push(&sk_v, "vr3", &json!({ "n": 3 }), None).await?;
        let _ = v_pend
            .push(&sk_v, "vr4", &json!({ "big": "y".repeat(300) }), None)
            .await?;
        assert!(v_pend.peek_newest(&sk_v_hash).await?.is_some());
        let _ = v_pend.count_failure(&sk_v_hash, "vr1").await?;
        let _ = v_pend.skip_after_failures(&sk_v_hash, "vr1").await?;
        let skipped_vk = v_pend.get_skipped(&sk_v_hash).await?;
        let _ = v_pend.acknowledge_skipped(&sk_v_hash, &skipped_vk).await;
        let _ = v_pend.remove_through(&sk_v_hash, "vr4").await?;
        let _ = v_pend.has_pending(&sk_v_hash).await?;

        // Clean up our own Valkey keys per AGENTS.md!
        use fred::interfaces::KeysInterface as _;
        let mut del_keys = vec![
            IncomingRequestPendingStore::get_list_key(&sk_v_hash),
            IncomingRequestPendingStore::get_requests_key(&sk_v_hash),
            IncomingRequestLatestPayloadStore::redis_key(&sk_v),
        ];
        if let Some(rk) = IncomingRequestReceivedAtStore::redis_key(&sk_v) {
            del_keys.push(rk);
        }
        let _: i64 = valkey.client().del(del_keys).await.unwrap_or(0);
    }

    Ok(())
}

// ============================================================================
// 2. Live PG + ClickHouse: evaluator openForEveryEmail, test response, order tracker,
//    records owners/recovery/archived policy, 2nd SNMP walk update, trap DNS/engineId,
//    infra_scoping PG tables & SecurityWatchlist, MonitorTest claiming + secrets,
//    TelemetryMonitorEvaluator deferred/LLM/baselines
// ============================================================================

struct TestCh5 {
    _clustered: Option<ou_testkit::TestClickHouseDatabase>,
    standalone: Option<(ClickHouseClient, String)>,
    client: ClickHouseClient,
}

impl TestCh5 {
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
                let db = format!("ou_cov_m5_{}", Uuid::new_v4().simple());
                admin
                    .execute(&format!("CREATE DATABASE IF NOT EXISTS {db}"))
                    .await?;
                let mut cfg = ClickHouseConfig::new(url);
                cfg.database = db.clone();
                let client = ClickHouseClient::new(cfg)?;
                client
                    .execute(
                        "CREATE TABLE MetricItemV3 (
                            _id String, createdAt DateTime, projectId String, serviceId String,
                            primaryEntityId String, primaryEntityType String, name String,
                            metricPointType String, time DateTime64(9), value Float64,
                            attributes Map(String, String), retentionDate DateTime
                        ) ENGINE = MergeTree() ORDER BY (projectId, name, time)",
                    )
                    .await?;
                client
                    .execute(
                        "CREATE TABLE MonitorLogV4 (
                            _id String, createdAt DateTime, projectId String, monitorId String,
                            time DateTime64(9), logBody String, retentionDate DateTime
                        ) ENGINE = MergeTree() ORDER BY (projectId, monitorId, time)",
                    )
                    .await?;
                client
                    .execute(
                        "CREATE TABLE SpanItemV3 (
                            _id String, createdAt DateTime, projectId String, serviceId String,
                            startTime DateTime64(9), durationUnixNano UInt64, statusCode UInt8,
                            name String, kind String, attributes Map(String, String),
                            retentionDate DateTime
                        ) ENGINE = MergeTree() ORDER BY (projectId, startTime)",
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

impl Drop for TestCh5 {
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

struct RecordStateHooks {
    pool: PgPool,
}

#[async_trait]
impl ModelHooks for RecordStateHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let table = ctx.table.table_name;
        if table == "Incident" || table == "Alert" {
            let (state_table, col) = if table == "Incident" {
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
                r#"SELECT "_id" FROM "{state_table}" WHERE "projectId" = $1 AND "isCreatedState" = true"#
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
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let table = ctx.table.table_name;
        if table == "IncidentStateTimeline" || table == "AlertStateTimeline" {
            let (rec_table, cur_col, rec_col, st_col) = if table == "IncidentStateTimeline" {
                (
                    "Incident",
                    "currentIncidentStateId",
                    "incidentId",
                    "incidentStateId",
                )
            } else {
                ("Alert", "currentAlertStateId", "alertId", "alertStateId")
            };
            let st_id = created
                .get(st_col)
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok());
            let rec_id = created
                .get(rec_col)
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok());
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"UPDATE "{rec_table}" SET "{cur_col}" = $1 WHERE "_id" = $2"#
            )))
            .bind(st_id)
            .bind(rec_id)
            .execute(&self.pool)
            .await
            .map_err(|e| DbError::Database(e.to_string()))?;
        }
        Ok(created)
    }
}

#[tokio::test]
async fn evaluator_email_records_owners_walk_update_traps_scoping_and_monitor_tests_live(
) -> TestResult {
    let Some((_pg_guard, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let Some(ch) = TestCh5::open().await? else {
        return Ok(());
    };
    let now = Utc::now();

    // Seed core project, statuses, severities, states, user, team, archived on-call policy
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
    let archived_policy_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'CovM5', $2)"#,
    )
    .bind(project_id)
    .bind(format!("covm5-{}", project_id.simple()))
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
    sqlx::query(r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState") VALUES ($1, 1, $2, 'Resolved', $3, '#00ff00', 2, false, false, true)"#)
        .bind(inc_res).bind(project_id).bind(format!("ir-{}", inc_res.simple())).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order", "isArchived") VALUES ($1, 1, $2, 'AS1', $3, '#ff0000', 1, false)"#)
        .bind(alert_sev).bind(project_id).bind(format!("as1-{}", alert_sev.simple())).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState") VALUES ($1, 1, $2, 'Trig', '#ff0000', 1, true, false, false)"#)
        .bind(alert_open).bind(project_id).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState") VALUES ($1, 1, $2, 'Res', '#00ff00', 2, false, false, true)"#)
        .bind(alert_res).bind(project_id).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "User" ("_id", "version", "email", "slug") VALUES ($1, 1, $2, $3)"#)
        .bind(user_id)
        .bind(format!("u-{}@example.com", user_id.simple()))
        .bind(format!("u-{}", user_id.simple()))
        .execute(&pool)
        .await?;
    sqlx::query(r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'NetOps', $3)"#)
        .bind(team_id).bind(project_id).bind(format!("netops-{}", team_id.simple())).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug", "isArchived") VALUES ($1, 1, $2, 'ArchivedPol', $3, true)"#)
        .bind(archived_policy_id).bind(project_id).bind(format!("archpol-{}", archived_policy_id.simple())).execute(&pool).await?;

    let mut hooks = PgHookRegistry::new();
    let hook_impl = Arc::new(RecordStateHooks { pool: pool.clone() });
    for table in [
        "Incident",
        "Alert",
        "IncidentStateTimeline",
        "AlertStateTimeline",
    ] {
        hooks.register(table, hook_impl.clone())?;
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
        Arc::new(InMemoryAuthResolver::new("covm5-jwt")),
        core_store.clone(),
    ));
    let local_cache = Arc::new(LocalCacheBackend::new(2048));
    let key_secrets = KeySecrets::new("covm5-master-secret", None);
    let evaluator = PgMonitorEvaluator::new(
        pool.clone(),
        Arc::new(CoreStatusWriter::new(core)),
        records.clone(),
        local_cache.clone(),
    )
    .with_clickhouse(ch.client.clone())
    .with_cache(local_cache.clone())
    .with_last_log_fence(ProbeLastLogWriteFence::new(
        local_cache.clone(),
        local_cache.clone(),
        Duration::from_secs(60),
    ))
    .with_secret_values_hidden(key_secrets.clone())
    .with_monitor_log_writer(Arc::new(ClickHouseMonitorLogWriter::new(ch.client.clone())))
    .with_receiving_coverage(ReceivingCoverage::new(pool.clone()));

    // --- 1. Incoming Email openForEveryEmail: auto-reply, open, dedup, reply thread, fallback ---
    let email_mon_id = Uuid::new_v4();
    let email_secret = Uuid::new_v4().to_string();
    let email_steps = json!({
        "_type": "MonitorSteps",
        "value": {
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
                                    "id": "crit-em",
                                    "name": "Every Email",
                                    "filterCondition": "All",
                                    "filters": [{ "checkOn": "Email Subject", "filterType": "Contains", "value": "ALERT" }],
                                    "changeMonitorStatus": true,
                                    "monitorStatusId": { "_type": "ObjectID", "value": down_id.to_string() },
                                    "openForEveryEmail": true,
                                    "createIncidents": true,
                                    "createAlerts": true,
                                    "incidents": [{
                                        "id": "inc-tpl-1",
                                        "title": "Email: {{emailSubject}}",
                                        "description": "From {{emailFrom}}",
                                        "incidentSeverityId": inc_sev.to_string(),
                                        "onCallPolicyIds": [archived_policy_id.to_string()],
                                        "autoResolveIncident": true
                                    }],
                                    "alerts": [{
                                        "id": "al-tpl-1",
                                        "title": "Email Alert: {{emailSubject}}",
                                        "description": "Body {{emailBody}}",
                                        "alertSeverityId": alert_sev.to_string(),
                                        "onCallPolicyIds": [archived_policy_id.to_string()],
                                        "autoResolveAlert": true
                                    }]
                                }
                            }]
                        }
                    }
                }
            }]
        }
    });
    sqlx::query(r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps", "incomingEmailSecretKey") VALUES ($1, 1, $2, 'EmEvery', $3, $4, $5, $6, $7)"#)
        .bind(email_mon_id).bind(project_id).bind(format!("emev-{}", email_mon_id.simple()))
        .bind(monitor_type::INCOMING_EMAIL).bind(op_id).bind(&email_steps).bind(&email_secret)
        .execute(&pool).await?;
    core_store
        .upsert_monitor(MonitorRecord {
            id: email_mon_id.to_string(),
            project_id: project_id.to_string(),
            name: "EmEvery".to_string(),
            monitor_type: monitor_type::INCOMING_EMAIL.to_string(),
            current_monitor_status_id: op_id.to_string(),
            is_active: true,
            is_monitoring_off: false,
            ..MonitorRecord::default()
        })
        .await?;

    // (a) Wrong secret key -> Refused
    let bad_res = evaluator
        .evaluate_incoming_email(
            &json!({ "monitorId": email_mon_id.to_string(), "emailSubject": "ALERT 1" }),
            Some(PresentedKey {
                column: MonitorKeyColumn::IncomingEmail,
                key: "wrong-key",
                secrets: &key_secrets,
            }),
            now,
        )
        .await;
    assert!(bad_res.is_err());

    // (b) Auto-reply skipped
    let _ = evaluator
        .evaluate_incoming_email(
            &json!({
                "monitorId": email_mon_id.to_string(),
                "emailFrom": "bot@example.com",
                "emailSubject": "ALERT Auto",
                "emailBody": "Out of office",
                "emailHeaders": { "auto-submitted": "auto-replied", "precedence": "bulk" },
                "emailReceivedAt": now.to_rfc3339()
            }),
            None,
            now,
        )
        .await?;

    // (c) Real email with Message-ID & attachments -> opens incident + alert + runs archived on-call policy
    let ev1 = evaluator
        .evaluate_incoming_email(
            &json!({
                "monitorId": email_mon_id.to_string(),
                "emailFrom": "ops@example.com",
                "emailTo": "alerts@example.com",
                "emailSubject": "ALERT Disk Full",
                "emailBody": "Disk 99%",
                "emailHeaders": { "message-id": "<msg-100@example.com>", "from": ["ops@example.com"] },
                "emailAttachments": [{ "filename": "diag.txt", "contentType": "text/plain", "size": 128 }],
                "emailReceivedAt": now.to_rfc3339()
            }),
            None,
            now,
        )
        .await?;
    assert!(!ev1.incidents_opened.is_empty());
    assert!(!ev1.alerts_opened.is_empty());

    // (d) Duplicate redelivery of same Message-ID -> deduplicated
    let ev_dup = evaluator
        .evaluate_incoming_email(
            &json!({
                "monitorId": email_mon_id.to_string(),
                "emailFrom": "ops@example.com",
                "emailSubject": "ALERT Disk Full",
                "emailBody": "Disk 99%",
                "emailHeaders": { "message-id": "<msg-100@example.com>" },
                "emailReceivedAt": now.to_rfc3339()
            }),
            None,
            now + ChronoDuration::seconds(5),
        )
        .await?;
    assert!(ev_dup.incidents_opened.is_empty());

    // (e) Thread reply with In-Reply-To -> adds internal note instead of opening new incident/alert
    let ev_rep = evaluator
        .evaluate_incoming_email(
            &json!({
                "monitorId": email_mon_id.to_string(),
                "emailFrom": "eng@example.com",
                "emailSubject": "Re: ALERT Disk Full",
                "emailBody": "Investigating now",
                "emailHeaders": {
                    "message-id": "<msg-101@example.com>",
                    "in-reply-to": "<msg-100@example.com>",
                    "references": "<msg-100@example.com> <other@example.com>"
                },
                "emailReceivedAt": (now + ChronoDuration::seconds(10)).to_rfc3339()
            }),
            None,
            now + ChronoDuration::seconds(10),
        )
        .await?;
    assert!(ev_rep.incidents_opened.is_empty());

    // (f) Fallback fingerprint without Message-ID
    let ev_fb = evaluator
        .evaluate_incoming_email(
            &json!({
                "monitorId": email_mon_id.to_string(),
                "emailFrom": "noc@example.com",
                "emailSubject": "ALERT NoMsgId",
                "emailBody": "No message-id header",
                "emailReceivedAt": (now + ChronoDuration::seconds(20)).to_rfc3339()
            }),
            None,
            now + ChronoDuration::seconds(20),
        )
        .await?;
    assert!(!ev_fb.incidents_opened.is_empty());

    // --- 2. evaluate_monitor_test_response + ProbeResultOrderTracker + record_not_evaluated ---
    let test_eval_ok = evaluator
        .evaluate_monitor_test_response(
            project_id,
            email_mon_id,
            monitor_type::INCOMING_EMAIL,
            &email_steps,
            Some("step-em"),
            &json!({ "emailSubject": "ALERT Test" }),
            now,
        )
        .await?;
    assert_eq!(test_eval_ok["criteriaMetId"], json!("crit-em"));
    let test_eval_missing = evaluator
        .evaluate_monitor_test_response(
            project_id,
            email_mon_id,
            monitor_type::INCOMING_EMAIL,
            &json!({}),
            None,
            &json!({}),
            now,
        )
        .await?;
    assert!(test_eval_missing["criteriaMetId"].is_null());

    let tracker = ProbeResultOrderTracker::with_cache(local_cache.clone());
    let _ = format!("{tracker:?}");
    let probe_id = Uuid::new_v4();
    tracker.record(email_mon_id, probe_id, 2000).await;
    tracker.record(email_mon_id, probe_id, 1500).await; // older ignored
    assert!(tracker.is_superseded(email_mon_id, probe_id, 1500).await);
    assert!(!tracker.is_superseded(email_mon_id, probe_id, 2500).await);
    let tracker2 = ProbeResultOrderTracker::with_cache(local_cache.clone());
    assert!(tracker2.is_superseded(email_mon_id, probe_id, 1500).await);

    evaluator
        .record_not_evaluated(NotEvaluatedRecord {
            project_id,
            monitor_id: email_mon_id,
            monitor_type: monitor_type::INCOMING_EMAIL,
            keep_response_content: true,
            check_payload: &json!({}),
            reason: PauseReason::Disabled,
            now,
        })
        .await;

    // --- 3. records/store: resolve_open_per_series & resolve_grouped_recoveries ---
    let templates = AutoResolveTemplates::of_steps(&email_steps);
    let resolving = Resolving {
        monitor_id: email_mon_id,
        project_id,
        templates: &templates,
        criteria_id: Some("crit-em"),
        root_cause: "recovered",
        series_resolved_explicitly: false,
    };
    let recoveries = IncomingRequestRecoveries {
        fingerprints: vec!["email:none".to_string()],
        fingerprints_by_criteria_id: HashMap::from([(
            "crit-em".to_string(),
            vec!["email:none".to_string()],
        )]),
        whole_monitor_criteria_ids: vec!["crit-em".to_string()],
    };
    let _ = records
        .resolve_grouped_recoveries(RecordKind::Incident, resolving, &recoveries)
        .await?;
    let _ = records
        .resolve_grouped_recoveries(RecordKind::Alert, resolving, &recoveries)
        .await?;
    let eval_set = HashSet::from(["crit-em".to_string()]);
    let _ = records
        .resolve_open_per_series(
            RecordKind::Incident,
            resolving,
            &eval_set,
            &HashMap::new(),
            None,
        )
        .await?;
    let _ = records
        .resolve_open_per_series(
            RecordKind::Alert,
            resolving,
            &eval_set,
            &HashMap::new(),
            None,
        )
        .await?;

    // --- 4. NetworkDevice owners + 2nd walk updating existing NetworkInterface + SNMP trap DNS/engineId/OIDs ---
    let dev_id = Uuid::new_v4();
    let nd_mon_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Probe" ("_id", "version", "projectId", "name", "slug", "key", "probeVersion", "connectionStatus") VALUES ($1, 1, $2, 'P5', $3, $4, '1.0.0', 'connected')"#)
        .bind(probe_id).bind(project_id).bind(format!("p5-{}", probe_id.simple())).bind(Uuid::new_v4().to_string())
        .execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "NetworkDevice" ("_id", "version", "projectId", "name", "slug", "hostname", "snmpEngineId") VALUES ($1, 1, $2, 'CoreSw', $3, 'localhost', '80001f8801020304')"#)
        .bind(dev_id).bind(project_id).bind(format!("coresw-{}", dev_id.simple())).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "NetworkDeviceOwnerUser" ("_id", "version", "projectId", "networkDeviceId", "userId") VALUES ($1, 1, $2, $3, $4)"#)
        .bind(Uuid::new_v4()).bind(project_id).bind(dev_id).bind(user_id).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "NetworkDeviceOwnerTeam" ("_id", "version", "projectId", "networkDeviceId", "teamId") VALUES ($1, 1, $2, $3, $4)"#)
        .bind(Uuid::new_v4()).bind(project_id).bind(dev_id).bind(team_id).execute(&pool).await?;

    let nd_steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-nd",
                    "networkDeviceId": dev_id.to_string(),
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [{
                                "_type": "MonitorCriteriaInstance",
                                "value": {
                                    "id": "crit-nd",
                                    "name": "Dev Down",
                                    "filterCondition": "All",
                                    "filters": [{ "checkOn": "Is Online", "filterType": "False" }],
                                    "changeMonitorStatus": true,
                                    "monitorStatusId": down_id.to_string(),
                                    "createIncidents": true,
                                    "incidents": [{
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
    sqlx::query(r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps") VALUES ($1, 1, $2, 'NdMon', $3, $4, $5, $6)"#)
        .bind(nd_mon_id).bind(project_id).bind(format!("ndmon-{}", nd_mon_id.simple()))
        .bind(monitor_type::NETWORK_DEVICE).bind(op_id).bind(&nd_steps)
        .execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "MonitorProbe" ("_id", "version", "projectId", "monitorId", "probeId", "isEnabled") VALUES ($1, 1, $2, $3, $4, true)"#)
        .bind(Uuid::new_v4()).bind(project_id).bind(nd_mon_id).bind(probe_id).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "MonitorNetworkDevice" ("_id", "version", "projectId", "monitorId", "networkDeviceId") VALUES ($1, 1, $2, $3, $4)"#)
        .bind(Uuid::new_v4()).bind(project_id).bind(nd_mon_id).bind(dev_id).execute(&pool).await?;
    core_store
        .upsert_monitor(MonitorRecord {
            id: nd_mon_id.to_string(),
            project_id: project_id.to_string(),
            name: "NdMon".to_string(),
            monitor_type: monitor_type::NETWORK_DEVICE.to_string(),
            current_monitor_status_id: op_id.to_string(),
            is_active: true,
            is_monitoring_off: false,
            ..MonitorRecord::default()
        })
        .await?;

    let walk_body = json!({
        "networkDeviceId": dev_id.to_string(),
        "isOnline": false,
        "snmpResponse": {
            "isOnline": false,
            "sysName": "CoreSw",
            "interfaces": [{
                "index": 1,
                "name": "Gi0/1",
                "alias": "Uplink",
                "adminStatus": 1,
                "operStatus": 2,
                "speedBps": 1_000_000_000_u64,
                "inOctets": 1000_u64,
                "outOctets": 2000_u64
            }],
            "tables": { "ifTable": { "rows": [{ "index": "1", "ifDescr": "Gi0/1" }] } }
        }
    });
    // Walk 1 inserts NetworkInterface + opens incident (calling resolve_network_device_owners!)
    let _ = process_network_device_poll(
        &pool,
        Some(&ch.client),
        &evaluator,
        probe_id,
        walk_body.clone(),
        now,
        None,
    )
    .await;
    // Walk 2 updates existing NetworkInterface row + merges tables + hydrates interfaces!
    let mut walk_body_2 = walk_body;
    walk_body_2["snmpResponse"]["interfaces"][0]["alias"] = json!("Uplink-Updated");
    walk_body_2["snmpResponse"]["interfaces"][0]["inOctets"] = json!(5000_u64);
    let _ = process_network_device_poll(
        &pool,
        Some(&ch.client),
        &evaluator,
        probe_id,
        walk_body_2,
        now + ChronoDuration::seconds(30),
        None,
    )
    .await;

    // SNMP traps with DNS resolution (`localhost` -> `127.0.0.1`), `snmpEngineId` match, and standard OIDs
    for oid in [
        "1.3.6.1.6.3.1.1.5.1",
        "1.3.6.1.6.3.1.1.5.2",
        "1.3.6.1.6.3.1.1.5.3",
        "1.3.6.1.6.3.1.1.5.4",
        "1.3.6.1.6.3.1.1.5.5",
        "1.3.6.1.6.3.1.1.5.6",
    ] {
        let _ = process_snmp_trap(
            &pool,
            Some(&ch.client),
            &evaluator,
            probe_id,
            json!({
                "sourceIpAddress": "127.0.0.1",
                "snmpEngineId": "80001f8801020304",
                "trapOid": oid,
                "varbinds": [{ "oid": "1.3.6.1.2.1.2.2.1.1.1", "value": "1" }],
                "receivedAt": now.to_rfc3339()
            }),
        )
        .await;
    }

    // --- 5. infra_scoping: live PG resource tables + SecurityWatchlist IPv4/IPv6 CIDR/wildcard/exact ---
    let host_id = Uuid::new_v4();
    let k8s_id = Uuid::new_v4();
    let sa_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Host" ("_id", "version", "projectId", "name", "slug", "hostIdentifier") VALUES ($1, 1, $2, 'Host1', $3, 'host-id-1')"#)
        .bind(host_id).bind(project_id).bind(format!("h1-{}", host_id.simple())).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "KubernetesCluster" ("_id", "version", "projectId", "name", "slug", "clusterIdentifier") VALUES ($1, 1, $2, 'Cl1', $3, 'cluster-id-1')"#)
        .bind(k8s_id).bind(project_id).bind(format!("c1-{}", k8s_id.simple())).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "StorageArray" ("_id", "version", "projectId", "name", "slug", "storageSystem") VALUES ($1, 1, $2, 'Arr1', $3, 'powermax')"#)
        .bind(sa_id).bind(project_id).bind(format!("sa1-{}", sa_id.simple())).execute(&pool).await?;

    let sc_h = resolve_infra_scope(
        &pool,
        project_id,
        monitor_type::HOST,
        Some(&obj(json!({ "resourceId": host_id.to_string() }))),
        None,
    )
    .await;
    assert!(!sc_h.sql_clauses.is_empty());
    let sc_k = resolve_infra_scope(
        &pool,
        project_id,
        monitor_type::KUBERNETES,
        Some(&obj(json!({ "resourceId": k8s_id.to_string() }))),
        None,
    )
    .await;
    assert!(!sc_k.sql_clauses.is_empty());
    let sc_s = resolve_infra_scope(
        &pool,
        project_id,
        monitor_type::STORAGE_ARRAY,
        Some(&obj(json!({ "resourceId": sa_id.to_string() }))),
        None,
    )
    .await;
    assert!(!sc_s.sql_clauses.is_empty());

    // SecurityWatchlist lookup by name & UUID + IPv4 CIDR + IPv6 CIDR + wildcard + exact
    let wl_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "SecurityWatchlist" ("_id", "version", "projectId", "name", "entityType", "source") VALUES ($1, 1, $2, 'BadActors', 'IP', 'Manual')"#)
        .bind(wl_id).bind(project_id).execute(&pool).await?;
    for val in [
        "10.0.0.0/8",
        "2001:db8::/32",
        "*.evil.example",
        "root",
        "  ",
    ] {
        sqlx::query(r#"INSERT INTO "SecurityWatchlistItem" ("_id", "version", "projectId", "securityWatchlistId", "value") VALUES ($1, 1, $2, $3, $4)"#)
            .bind(Uuid::new_v4()).bind(project_id).bind(wl_id).bind(val).execute(&pool).await?;
    }
    let wl_clauses = compile_security_watchlist_clauses(
        &pool,
        project_id,
        Some(&json!([
            { "field": "principalIp", "watchlist": "BadActors" },
            { "field": "principalUser", "watchlist": wl_id.to_string() },
            { "field": "principalHost", "watchlist": "BadActors" },
            { "field": "principalIp", "watchlist": "BadActors", "isNotOnList": true }
        ])),
    )
    .await;
    assert_eq!(wl_clauses.len(), 4);

    // --- 6. probe_store: claim_monitor_tests_for_request with ProbePendingWorkHints + MonitorSecret ---
    let sec_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "MonitorSecret" ("_id", "version", "projectId", "name", "secretValue", "secretType", "monitorAccess", "createdAt", "updatedAt") VALUES ($1, 1, $2, 'API_KEY', 'super-secret-value', 'Text', $3, NOW(), NOW())"#)
        .bind(sec_id).bind(project_id).bind(monitor_access::ALL_MONITORS).execute(&pool).await?;
    let test_id = Uuid::new_v4();
    let api_test_steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "s-api",
                    "monitorDestination": { "_type": "URL", "value": "https://example.com?k={{monitorSecrets.API_KEY}}" },
                    "requestHeaders": { "X-Key": "{{monitorSecrets.API_KEY}}" }
                }
            }]
        }
    });
    sqlx::query(r#"INSERT INTO "MonitorTest" ("_id", "version", "projectId", "probeId", "monitorId", "monitorType", "monitorSteps", "isInQueue") VALUES ($1, 1, $2, $3, $4, 'API', $5, true)"#)
        .bind(test_id).bind(project_id).bind(probe_id).bind(nd_mon_id).bind(&api_test_steps).execute(&pool).await?;

    let hints = ProbePendingWorkHints::new(Some(local_cache.clone()));
    let probe_store = PgProbeStore::new(pool.clone(), service, "covm5-master-secret", None)
        .with_pending_work_hints(hints);
    let (claimed_tests, _, _) = probe_store
        .claim_monitor_tests_for_request(
            &probe_id.to_string(),
            10,
            &json!({ "capabilities": ["hide-secret-values-in-logs"] }),
        )
        .await?;
    assert_eq!(claimed_tests.len(), 1);
    let (claimed_empty, _, _) = probe_store
        .claim_monitor_tests_for_request(&probe_id.to_string(), 10, &json!({}))
        .await?;
    assert!(claimed_empty.is_empty());

    let probe_resp = json!({ "responseBody": "leaked super-secret-value" });
    let _ = evaluator
        .hide_monitor_test_secret_values(project_id, Some(nd_mon_id), &api_test_steps, &probe_resp)
        .await;

    // --- 7. ClickHouse: 5-week same-hour anomaly baseline + PromQL escapes/unary/service_ids + TelemetryMonitorEvaluator ---
    let mut ndjson = String::new();
    for week in 1..=5 {
        let ts = now - ChronoDuration::days(week * 7);
        ndjson.push_str(&serialize_metric_points_ndjson(&[MonitorMetricPoint {
            project_id,
            primary_entity_id: nd_mon_id,
            primary_entity_type: "Monitor",
            name: "weekly_metric".to_string(),
            point_type: "Gauge",
            time: ts,
            value: 50.0 + week as f64,
            attributes: BTreeMap::from([("msg".to_string(), "a\nb\tc\\d".to_string())]),
            monitor_step_id: None,
            retention_days: 60,
        }]));
    }
    ndjson.push_str(&serialize_metric_points_ndjson(&[MonitorMetricPoint {
        project_id,
        primary_entity_id: nd_mon_id,
        primary_entity_type: "Monitor",
        name: "weekly_metric".to_string(),
        point_type: "Gauge",
        time: now - ChronoDuration::minutes(1),
        value: 100.0,
        attributes: BTreeMap::from([("msg".to_string(), "a\nb\tc\\d".to_string())]),
        monitor_step_id: None,
        retention_days: 30,
    }]));
    ch.client
        .insert_json_each_row_bytes(METRIC_TABLE, ndjson.as_bytes())
        .await?;

    let b5 = fetch_metric_anomaly_baseline(
        &ch.client,
        project_id,
        "weekly_metric",
        &[
            format!("projectId = '{}'", project_id),
            "name = 'weekly_metric'".to_string(),
        ],
        40,
        now,
    )
    .await;
    assert!(b5.is_some());

    let pql = evaluate_promql_query(
        &ch.client,
        project_id,
        r#"+{__name__!~"other.*", msg="a\nb\tc\\d"}"#,
        now - ChronoDuration::minutes(10),
        now,
        &[],
    )
    .await?;
    assert!(!pql.series.is_empty());
    let _ = evaluate_promql_query(
        &ch.client,
        project_id,
        r#"+{__name__!~"other.*"}"#,
        now - ChronoDuration::minutes(10),
        now,
        &["svc-1".to_string()],
    )
    .await?;

    let tel_eval = TelemetryMonitorEvaluator::new(pool.clone(), ch.client.clone(), evaluator);
    let _ = format!("{tel_eval:?}");
    let _ = tel_eval.pool();

    Ok(())
}
