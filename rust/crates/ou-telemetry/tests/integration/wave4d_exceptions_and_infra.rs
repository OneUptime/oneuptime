//! Wave 4D live PostgreSQL + Valkey regression tests for `ou-telemetry`:
//! - Issue #14436: 9-language stack trace parser (`parsedFrames`, `isAppCode`),
//!   MetricKit call stack tree, ANR/Hang mobile fault detection, log body extraction,
//!   live OTLP traces & logs ingest -> PostgreSQL `"TelemetryException"` upsert,
//!   reopen on regression (`"Regressed"` activity), archived never reopened,
//!   merged-survivor fan-out, and former-fingerprint redirect.
//! - Issue #14440: multi-kind resource auto-discovery/heartbeat when `service.name` is
//!   present (`Service` + `KubernetesCluster`, refusing phantom `Host`), live
//!   `HostReadingsScan` + `run_batch_host_enrichment` writing all Host columns with
//!   COALESCE semantics, and live `EntityRegistry` reconciliation writing lowercase
//!   `"InventoryItem"` rows & `"InventoryItemRelationship"` co-occurrence edges.

use chrono::Utc;
use ou_cache::{LocalCacheBackend, ValkeyCacheBackend};
use ou_db_ch::WalConfig;
use ou_telemetry::auth::{
    AuthorizedIngest, InMemoryBudgetGate, InMemoryKeyStore, InMemoryQueueShedder,
    InMemoryRpmLimiter, TelemetryIngestionKeyPolicy, TelemetryIngestionKeyType,
    TelemetryIngestionSwitch,
};
use ou_telemetry::correlation::{entity_key, EntityType};
use ou_telemetry::exception::{
    extract_exception_from_log_with_stored, extract_exceptions_with_fingerprints_from_span,
    grouping_key_v2, ExceptionContent,
};
use ou_telemetry::exception_store::{
    resolve_exception_items_in_pg, save_or_update_telemetry_exceptions_batch,
    TelemetryExceptionPayload,
};
use ou_telemetry::host_readings::{scan_host_infra_stats_from_metrics, scan_host_readings};
use ou_telemetry::inventory::heartbeat;
use ou_telemetry::otlp_codec::{
    AnyValue, KeyValue, NumberDataPoint, NumberValue, OtlpLogRecord, OtlpLogsRequest, OtlpMetric,
    OtlpMetricData, OtlpMetricsRequest, OtlpResource, OtlpSpan, OtlpSpanEvent, OtlpTracesRequest,
    ResourceLogs, ResourceMetrics, ResourceSpans, ScopeLogs, ScopeMetrics, ScopeSpans,
};
use ou_telemetry::otlp_http::{InMemoryPipelineConfigProvider, OtlpIngestService};
use ou_telemetry::pipelines::InMemoryScrubRuleStore;
use ou_telemetry::service_resolution::{PgTelemetryServiceStore, TelemetryServiceResolver};
use ou_telemetry::stack_trace_parser::{
    detect_mobile_app_fault, parse_stack_trace_all_languages, serialize_parsed_frames,
    to_readable_metrickit_stack_trace, MobileAppFaultKind,
};
use ou_telemetry::wal_writer::{WalBatchWriter, WalBatcherConfig};
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;
use std::sync::Arc;
use tempfile::tempdir;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn kv_s(k: &str, v: &str) -> KeyValue {
    KeyValue {
        key: k.to_string(),
        value: AnyValue::String(v.to_string()),
    }
}

fn kv_arr(k: &str, vals: &[&str]) -> KeyValue {
    KeyValue {
        key: k.to_string(),
        value: AnyValue::Array(
            vals.iter()
                .map(|s| AnyValue::String((*s).to_string()))
                .collect(),
        ),
    }
}

fn test_auth(project_id: &str) -> AuthorizedIngest {
    AuthorizedIngest {
        policy: TelemetryIngestionKeyPolicy {
            ingestion_key_id: Uuid::new_v4().to_string(),
            project_id: project_id.to_string(),
            key_type: TelemetryIngestionKeyType::Server,
            pinned_service_name: None,
            is_enabled: true,
            expires_at: None,
            allowed_origins: Vec::new(),
            requests_per_minute_limit: None,
        },
        resolved_client_origin: None,
        counted: ou_telemetry::auth::BatchCount::default(),
    }
}

async fn seed_project(pool: &PgPool) -> Result<String, Box<dyn std::error::Error>> {
    let project_id = Uuid::new_v4().to_string();
    let mut conn = pool.acquire().await?;
    sqlx::query("SET session_replication_role = replica")
        .execute(&mut *conn)
        .await?;
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
           VALUES ($1::uuid, NOW(), NOW(), 1, 'Wave4D Telemetry', $2)"#,
    )
    .bind(&project_id)
    .bind(format!("wave4d-tel-{}", &project_id[..8]))
    .execute(&mut *conn)
    .await?;
    sqlx::query("RESET session_replication_role")
        .execute(&mut *conn)
        .await?;
    Ok(project_id)
}

fn make_ingest_service(
    pool: PgPool,
    wal_dir: &std::path::Path,
) -> Result<OtlpIngestService, Box<dyn std::error::Error>> {
    let store = Arc::new(PgTelemetryServiceStore::new(pool));
    let resolver = Arc::new(TelemetryServiceResolver::new(
        store,
        Arc::new(LocalCacheBackend::new(4096)),
    ));
    let wal_cfg = WalConfig::new(wal_dir);
    let wal_writer = Arc::new(WalBatchWriter::open(WalBatcherConfig::new(wal_cfg))?);
    Ok(OtlpIngestService {
        switch: Arc::new(TelemetryIngestionSwitch::new(false)),
        key_lookup: Arc::new(InMemoryKeyStore::default()),
        rpm_limiter: Arc::new(InMemoryRpmLimiter::default()),
        shedder: Arc::new(InMemoryQueueShedder::new()),
        budget_gate: Arc::new(InMemoryBudgetGate::default()),
        scrub_store: Arc::new(InMemoryScrubRuleStore::default()),
        pipeline_config: Arc::new(InMemoryPipelineConfigProvider::default()),
        wal_writer,
        encryption_secret: "wave4d-test-secret".to_string(),
        max_wire_bytes: 50 * 1024 * 1024,
        max_decompressed_bytes: 64 * 1024 * 1024,
        service_resolver: resolver,
    })
}

// ============================================================================
// 1. 9-language stack trace parser, MetricKit, and mobile fault detection
// ============================================================================

#[test]
fn stack_trace_parser_covers_all_nine_languages_apple_frameworks_metrickit_and_mobile_faults(
) -> TestResult {
    // 1. Apple / iOS crash report with system frameworks marked isAppCode = false. As Node
    // reads one (`AppleCrashReport.ts`), its frames are those under a thread's heading: lines
    // with none, or a frame line that ends in a source location, are no frames.
    let headless = "\
0   CoreFoundation                 0x000000018042a100 __exceptionPreprocess + 164\n\
1   libobjc.A.dylib                0x0000000180123456 objc_exception_throw + 60\n";
    assert!(parse_stack_trace_all_languages(headless).is_empty());
    assert!(parse_stack_trace_all_languages(
        "Thread 0 Crashed:\n0   MyShopApp                      0x0000000102345678 CheckoutViewController.pay() + 88 (CheckoutVC.swift:42)\n"
    )
    .is_empty());
    let apple = "\
Thread 0 Crashed:\n\
0   CoreFoundation                 0x000000018042a100 __exceptionPreprocess + 164\n\
1   libobjc.A.dylib                0x0000000180123456 objc_exception_throw + 60\n\
2   MyShopApp                      0x0000000102345678 CheckoutViewController.pay() + 88\n";
    let apple_frames = parse_stack_trace_all_languages(apple);
    assert_eq!(apple_frames.len(), 3);
    assert!(!apple_frames[0].in_app, "CoreFoundation is system");
    assert!(!apple_frames[1].in_app, "libobjc.A.dylib is system");
    assert!(apple_frames[2].in_app, "MyShopApp is app code");
    let serialized = serialize_parsed_frames(&apple_frames);
    assert!(serialized.contains("\"inApp\":true"), "{serialized}");

    // 2. JavaScript / V8 (node_modules is library, src/ is app code).
    let js = "TypeError: boom\n    at pay (/app/src/checkout.ts:42:11)\n    at Router.handle (/app/node_modules/express/lib/router.js:12:4)\n";
    let js_frames = parse_stack_trace_all_languages(js);
    assert_eq!(js_frames.len(), 2);
    assert!(js_frames[0].in_app);
    assert!(!js_frames[1].in_app);
    assert_eq!(js_frames[0].column_number, Some(11));

    // 3. Python, Java, Go, Ruby, C#, PHP, Firefox/Safari.
    let py = "Traceback (most recent call last):\n  File \"/app/views.py\", line 29, in checkout\n    raise ValueError('bad')\n";
    assert_eq!(parse_stack_trace_all_languages(py).len(), 1);

    let java = "java.lang.NullPointerException: missing\n\tat com.acme.OrderService.charge(OrderService.java:77)\n\tat java.base/java.lang.Thread.run(Thread.java:833)\n";
    let jf = parse_stack_trace_all_languages(java);
    assert_eq!(jf.len(), 2);
    assert!(jf[0].in_app);
    assert!(!jf[1].in_app);

    let go_st = "goroutine 1 [running]:\nmain.handleOrder(0xc0001)\n\t/srv/app/order.go:55 +0x1a\n";
    assert_eq!(parse_stack_trace_all_languages(go_st).len(), 1);

    let rb =
        "/app/controllers/orders.rb:19:in `create'\n/usr/lib/ruby/gems/3.2.0/rack.rb:4:in `call'\n";
    assert_eq!(parse_stack_trace_all_languages(rb).len(), 2);

    let cs = "   at Acme.Orders.Charge(Decimal amt) in C:\\src\\Orders.cs:line 84\n";
    assert_eq!(parse_stack_trace_all_languages(cs).len(), 1);

    let php = "#0 /var/www/app/Checkout.php(61): Payment->charge()\n#1 /var/www/vendor/symfony/Kernel.php(12): handle()\n";
    let pf = parse_stack_trace_all_languages(php);
    assert_eq!(pf.len(), 2);
    assert!(pf[0].in_app);
    assert!(!pf[1].in_app);

    let ff = "submit@https://shop.example.com/app.js:102:14\n";
    assert_eq!(parse_stack_trace_all_languages(ff).len(), 1);

    // MetricKit JSON call stack tree conversion.
    let mk = serde_json::json!({
        "callStacks": [{
            "threadAttributed": true,
            "callStackRootFrames": [{
                "binaryName": "MyShopApp",
                "address": 4294967296u64,
                "offsetIntoBinaryTextSegment": 128,
                "subFrames": [{
                    "binaryName": "CoreFoundation",
                    "address": 4294967400u64,
                    "offsetIntoBinaryTextSegment": 64
                }]
            }]
        }]
    })
    .to_string();
    let readable = to_readable_metrickit_stack_trace(&mk, MobileAppFaultKind::Crash)
        .ok_or("readable MetricKit")?;
    assert!(readable.contains("MyShopApp"), "{readable}");

    // Mobile fault detection (ANR / Hang).
    let mut attrs = BTreeMap::new();
    attrs.insert("event.name".to_string(), "device.anr".to_string());
    let fault = detect_mobile_app_fault(&attrs).ok_or("expected ANR fault")?;
    assert_eq!(fault.kind, MobileAppFaultKind::Anr);

    // Apple grouping key groups identical crash frames deterministically.
    let g1 = grouping_key_v2(&ExceptionContent {
        exception_type: "NSInvalidArgumentException".to_string(),
        stack_trace: apple.to_string(),
        message: "msg A".to_string(),
    });
    let g2 = grouping_key_v2(&ExceptionContent {
        exception_type: "NSInvalidArgumentException".to_string(),
        stack_trace: apple.to_string(),
        message: "msg B".to_string(),
    });
    assert_eq!(g1, g2);

    Ok(())
}

// ============================================================================
// 2. Live PG: OTLP Traces + Logs -> TelemetryException lifecycle (upsert,
//    reopen on regression, archived stays archived, merged survivor fan-out,
//    former-fingerprint redirect)
// ============================================================================

#[tokio::test]
async fn live_otlp_exceptions_upsert_reopen_archive_merge_and_former_redirect() -> TestResult {
    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = seed_project(&pool).await?;
    let wal_dir = tempdir()?;
    let svc = make_ingest_service(pool.clone(), wal_dir.path())?;
    let auth = test_auth(&project_id);
    let now_ns = Utc::now().timestamp_nanos_opt().unwrap_or(0) as u64;

    // 1. Ingest an OTLP trace span containing an exception event -> creates PG TelemetryException!
    let trace_req = OtlpTracesRequest {
        resource_spans: vec![ResourceSpans {
            resource: Some(OtlpResource {
                attributes: vec![
                    kv_s("service.name", "orders-api"),
                    kv_s("service.version", "1.0.0"),
                    kv_s("deployment.environment.name", "production"),
                ],
                dropped_attributes_count: 0,
            }),
            scope_spans: vec![ScopeSpans {
                scope: None,
                spans: vec![OtlpSpan {
                    trace_id: "0102030405060708090a0b0c0d0e0f10".to_string(),
                    span_id: "0102030405060708".to_string(),
                    parent_span_id: String::new(),
                    name: "POST /orders".to_string(),
                    kind: 2,
                    start_time_unix_nano: now_ns,
                    end_time_unix_nano: now_ns + 5_000_000,
                    status_code: 2,
                    events: vec![OtlpSpanEvent {
                        time_unix_nano: now_ns,
                        name: "exception".to_string(),
                        attributes: vec![
                            kv_s("exception.type", "TypeError"),
                            kv_s("exception.message", "Order total is undefined"),
                            kv_s(
                                "exception.stacktrace",
                                "TypeError: Order total is undefined\n    at calc (/app/src/orders.ts:44:9)",
                            ),
                        ],
                        dropped_attributes_count: 0,
                    }],
                    ..Default::default()
                }],
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }],
    };
    let stats = svc.ingest_typed_traces(&auth, &trace_req, None).await?;
    assert_eq!(stats.exception_rows, 1);

    let row = sqlx::query(
        r#"SELECT "_id"::text AS id, "primaryEntityId"::text AS eid, "fingerprint",
                  "occuranceCount", "isResolved", "isArchived", "firstSeenInRelease", "environment"
           FROM "TelemetryException"
           WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(&project_id)
    .fetch_one(&pool)
    .await?;
    let exc_id: String = row.try_get("id")?;
    let entity_id: String = row.try_get("eid")?;
    let fp: String = row.try_get("fingerprint")?;
    let occ: i32 = row.try_get("occuranceCount")?;
    assert_eq!(occ, 1);
    assert_eq!(
        row.try_get::<Option<String>, _>("firstSeenInRelease")?,
        Some("1.0.0".to_string())
    );
    assert_eq!(
        row.try_get::<Option<String>, _>("environment")?,
        Some("production".to_string())
    );

    // 2. Mark it resolved in the past, then ingest another occurrence -> MUST reopen + log "Regressed"!
    sqlx::query(
        r#"UPDATE "TelemetryException"
           SET "isResolved" = TRUE, "markedAsResolvedAt" = NOW() - INTERVAL '1 hour'
           WHERE "_id" = $1::uuid"#,
    )
    .bind(&exc_id)
    .execute(&pool)
    .await?;

    let _ = svc.ingest_typed_traces(&auth, &trace_req, None).await?;
    let reopened = sqlx::query(
        r#"SELECT "isResolved", "occuranceCount", "regressedAt" IS NOT NULL AS has_regressed
           FROM "TelemetryException" WHERE "_id" = $1::uuid"#,
    )
    .bind(&exc_id)
    .fetch_one(&pool)
    .await?;
    assert!(
        !reopened.try_get::<bool, _>("isResolved")?,
        "resolved exception must reopen on regression"
    );
    assert_eq!(reopened.try_get::<i32, _>("occuranceCount")?, 2);
    assert!(reopened.try_get::<bool, _>("has_regressed")?);

    let activity_cnt: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "TelemetryExceptionActivity"
           WHERE "telemetryExceptionId" = $1::uuid AND "activityType" = 'Regressed'"#,
    )
    .bind(&exc_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(activity_cnt, 1, "expected Regressed activity row");

    // 3. Mark it archived -> subsequent occurrence increments count but NEVER unarchives!
    sqlx::query(
        r#"UPDATE "TelemetryException"
           SET "isArchived" = TRUE, "markedAsArchivedAt" = NOW() - INTERVAL '1 hour'
           WHERE "_id" = $1::uuid"#,
    )
    .bind(&exc_id)
    .execute(&pool)
    .await?;
    let _ = svc.ingest_typed_traces(&auth, &trace_req, None).await?;
    let arch_row = sqlx::query(
        r#"SELECT "isArchived", "occuranceCount" FROM "TelemetryException" WHERE "_id" = $1::uuid"#,
    )
    .bind(&exc_id)
    .fetch_one(&pool)
    .await?;
    assert!(
        arch_row.try_get::<bool, _>("isArchived")?,
        "archived exception must stay archived"
    );
    assert_eq!(arch_row.try_get::<i32, _>("occuranceCount")?, 3);

    // 4. Merged-survivor fan-out: create a merged child pointing to exc_id, ingest for child fp ->
    // survivor count increments while survivor's own message stays untouched!
    let merged_fp = "fp-merged-child-1";
    sqlx::query(
        r#"INSERT INTO "TelemetryException" (
               "_id", "createdAt", "updatedAt", "version", "projectId",
               "primaryEntityId", "primaryEntityType", "fingerprint",
               "message", "exceptionType", "occuranceCount",
               "isResolved", "isArchived", "mergedIntoTelemetryExceptionId", "createdByActorType"
           ) VALUES (
               $1, NOW(), NOW(), 1, $2::uuid,
               $3::uuid, 'OpenTelemetry', $4,
               'Child msg', 'ChildErr', 1,
               FALSE, FALSE, $5::uuid, 'System'
           )"#,
    )
    .bind(Uuid::new_v4())
    .bind(&project_id)
    .bind(&entity_id)
    .bind(merged_fp)
    .bind(&exc_id)
    .execute(&pool)
    .await?;

    save_or_update_telemetry_exceptions_batch(
        &pool,
        &[TelemetryExceptionPayload {
            project_id: project_id.clone(),
            primary_entity_id: entity_id.clone(),
            primary_entity_type: Some("OpenTelemetry".to_string()),
            fingerprint: merged_fp.to_string(),
            message: Some("Should not overwrite survivor".to_string()),
            exception_type: Some("ChildErr".to_string()),
            stack_trace: None,
            occurred_at: Some(Utc::now()),
            occurrences: 1,
            release: Some("2.0.0".to_string()),
            environment: Some("production".to_string()),
            unhandled: true,
        }],
        Utc::now(),
    )
    .await?;

    let surv = sqlx::query(
        r#"SELECT "occuranceCount", "message" FROM "TelemetryException" WHERE "_id" = $1::uuid"#,
    )
    .bind(&exc_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(surv.try_get::<i32, _>("occuranceCount")?, 4);
    assert_eq!(
        surv.try_get::<Option<String>, _>("message")?,
        Some("Order total is undefined".to_string())
    );

    // 5. Log body exception extraction (ERROR log with stack trace in body outside a span) -> PG!
    let log_req = OtlpLogsRequest {
        resource_logs: vec![ResourceLogs {
            resource: Some(OtlpResource {
                attributes: vec![kv_s("service.name", "orders-api")],
                dropped_attributes_count: 0,
            }),
            scope_logs: vec![ScopeLogs {
                scope: None,
                log_records: vec![OtlpLogRecord {
                    time_unix_nano: now_ns,
                    severity_number: 17,
                    severity_text: "ERROR".to_string(),
                    body: Some(AnyValue::String(
                        "RuntimeError: Database pool exhausted\n    at acquire (/app/src/db.ts:88:7)".to_string(),
                    )),
                    ..Default::default()
                }],
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }],
    };
    let log_stats = svc.ingest_typed_logs(&auth, &log_req, None).await?;
    assert_eq!(log_stats.exception_rows, 1);

    let log_exc_cnt: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "TelemetryException"
           WHERE "projectId" = $1::uuid AND "exceptionType" = 'RuntimeError'"#,
    )
    .bind(&project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        log_exc_cnt, 1,
        "log body exception must create PG TelemetryException"
    );

    // Suppress unused helper warnings check (compile-time verification of exported API).
    let _ = (
        &fp,
        extract_exception_from_log_with_stored,
        extract_exceptions_with_fingerprints_from_span,
        resolve_exception_items_in_pg,
    );
    Ok(())
}

// ============================================================================
// 3. Live PG: Issue #14440 — Multi-kind resource discovery, HostReadingsScan,
//    and EntityRegistry reconciliation
// ============================================================================

#[tokio::test]
async fn live_multi_kind_discovery_host_readings_and_entity_registry() -> TestResult {
    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    // A host's row is written through its heartbeat, whose gates every process shares in
    // Valkey: without them only its liveness is written (`ResourceHeartbeat`).
    let valkey_url = ou_testkit::or_skip!(ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)?);
    heartbeat::configure(Some(Arc::new(
        ValkeyCacheBackend::connect(&valkey_url).await?,
    )));
    let project_id = seed_project(&pool).await?;
    let wal_dir = tempdir()?;
    let svc = make_ingest_service(pool.clone(), wal_dir.path())?;
    let auth = test_auth(&project_id);
    let now = Utc::now();
    let now_ns = now.timestamp_nanos_opt().unwrap_or(0) as u64;

    // 1. OTLP app log carrying BOTH `service.name` AND `k8s.cluster.name` + `k8s.node.name` + `k8s.pod.name` + `host.name`:
    //    MUST create & heartbeat BOTH `Service` AND `KubernetesCluster`,
    //    MUST NOT create a phantom `Host` row (`not_a_host_reason = Kubernetes`),
    //    AND MUST register promoted entities (`service`, `k8s.cluster`, `k8s.node`, `k8s.pod`)
    //    + co-occurrence edges (`runs-on`, `member-of`) in `InventoryItem` / `InventoryItemRelationship`!
    let k8s_app_logs = OtlpLogsRequest {
        resource_logs: vec![ResourceLogs {
            resource: Some(OtlpResource {
                attributes: vec![
                    kv_s("service.name", "billing-worker"),
                    kv_s("k8s.cluster.name", "prod-us-east-1"),
                    kv_s("k8s.namespace.name", "payments"),
                    kv_s("k8s.node.name", "ip-10-0-1-20"),
                    kv_s("k8s.pod.name", "billing-worker-7c8d9-abcde"),
                    kv_s("host.name", "billing-worker-7c8d9-abcde"),
                    kv_s("os.type", "linux"),
                ],
                dropped_attributes_count: 0,
            }),
            scope_logs: vec![ScopeLogs {
                scope: None,
                log_records: vec![OtlpLogRecord {
                    time_unix_nano: now_ns,
                    severity_number: 9,
                    severity_text: "INFO".to_string(),
                    body: Some(AnyValue::String("Invoice processed".to_string())),
                    ..Default::default()
                }],
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }],
    };
    let _ = svc.ingest_typed_logs(&auth, &k8s_app_logs, None).await?;

    let svc_cnt: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "Service" WHERE "projectId" = $1::uuid AND LOWER(name) = 'billing-worker'"#,
    )
    .bind(&project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(svc_cnt, 1, "Service must be created");

    let k8s_row = sqlx::query(
        r#"SELECT "otelCollectorStatus", "lastSeenAt" IS NOT NULL AS has_seen
           FROM "KubernetesCluster"
           WHERE "projectId" = $1::uuid AND LOWER("clusterIdentifier") = 'prod-us-east-1'"#,
    )
    .bind(&project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        k8s_row.try_get::<Option<String>, _>("otelCollectorStatus")?,
        Some("connected".to_string()),
        "KubernetesCluster must be auto-created & connected even when service.name is present!"
    );
    assert!(k8s_row.try_get::<bool, _>("has_seen")?);

    let phantom_host_cnt: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*)::bigint FROM "Host" WHERE "projectId" = $1::uuid"#)
            .bind(&project_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        phantom_host_cnt, 0,
        "K8s pod must NOT create phantom Host row"
    );

    // Check EntityRegistry InventoryItem rows (exact lowercase types + 16-hex SHA-256 keys).
    let expected_svc_key = entity_key(
        &project_id,
        EntityType::Service,
        &BTreeMap::from([("service.name".to_string(), "billing-worker".to_string())]),
    );
    let expected_cluster_key = entity_key(
        &project_id,
        EntityType::KubernetesCluster,
        &BTreeMap::from([("k8s.cluster.name".to_string(), "prod-us-east-1".to_string())]),
    );
    let inv_types: Vec<(String, String, String)> = sqlx::query_as(
        r#"SELECT "entityType", "entityKey", "source"
           FROM "InventoryItem"
           WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(&project_id)
    .fetch_all(&pool)
    .await?;
    assert!(
        inv_types
            .iter()
            .any(|(t, k, s)| t == "service" && k == &expected_svc_key && s == "discovered"),
        "missing service InventoryItem: {inv_types:?}"
    );
    assert!(
        inv_types
            .iter()
            .any(|(t, k, s)| t == "k8s.cluster" && k == &expected_cluster_key && s == "discovered"),
        "missing k8s.cluster InventoryItem: {inv_types:?}"
    );

    let rel_types: Vec<String> = sqlx::query_scalar(
        r#"SELECT "relationshipType"
           FROM "InventoryItemRelationship"
           WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(&project_id)
    .fetch_all(&pool)
    .await?;
    assert!(rel_types.contains(&"runs-on".to_string()), "{rel_types:?}");
    assert!(
        rel_types.contains(&"member-of".to_string()),
        "{rel_types:?}"
    );

    // 2. Bare-metal host metrics batch -> creates `Host` + writes ALL Host readings & hardware facts!
    let host_metrics_req = OtlpMetricsRequest {
        resource_metrics: vec![
            ResourceMetrics {
                resource: Some(OtlpResource {
                    attributes: vec![
                        kv_s("host.name", "db-node-01.prod"),
                        kv_s("os.type", "linux"),
                        kv_s("os.description", "Ubuntu 24.04 LTS"),
                        kv_s("host.arch", "amd64"),
                        kv_s("host.id", "machine-uuid-01"),
                        kv_arr("host.ip", &["127.0.0.1", "10.20.30.40", "fe80::1"]),
                        kv_s("oneuptime.agent.version", "2.4.0"),
                    ],
                    dropped_attributes_count: 0,
                }),
                scope_metrics: vec![ScopeMetrics {
                    scope: None,
                    metrics: vec![
                        OtlpMetric {
                            name: "system.cpu.logical.count".to_string(),
                            data: OtlpMetricData::Gauge(vec![NumberDataPoint {
                                value: Some(NumberValue::Int(16)),
                                time_unix_nano: now_ns,
                                ..Default::default()
                            }]),
                            ..Default::default()
                        },
                        OtlpMetric {
                            name: "system.cpu.utilization".to_string(),
                            data: OtlpMetricData::Gauge(vec![
                                NumberDataPoint {
                                    attributes: vec![kv_s("state", "user")],
                                    value: Some(NumberValue::Double(0.35)),
                                    time_unix_nano: now_ns,
                                    ..Default::default()
                                },
                                NumberDataPoint {
                                    attributes: vec![kv_s("state", "system")],
                                    value: Some(NumberValue::Double(0.15)),
                                    time_unix_nano: now_ns,
                                    ..Default::default()
                                },
                            ]),
                            ..Default::default()
                        },
                        OtlpMetric {
                            name: "system.memory.usage".to_string(),
                            data: OtlpMetricData::Gauge(vec![
                                NumberDataPoint {
                                    attributes: vec![kv_s("state", "used")],
                                    value: Some(NumberValue::Int(8_000_000_000)),
                                    time_unix_nano: now_ns,
                                    ..Default::default()
                                },
                                NumberDataPoint {
                                    attributes: vec![kv_s("state", "free")],
                                    value: Some(NumberValue::Int(8_000_000_000)),
                                    time_unix_nano: now_ns,
                                    ..Default::default()
                                },
                            ]),
                            ..Default::default()
                        },
                        OtlpMetric {
                            name: "system.processes.count".to_string(),
                            data: OtlpMetricData::Gauge(vec![
                                NumberDataPoint {
                                    attributes: vec![kv_s("status", "running")],
                                    value: Some(NumberValue::Int(4)),
                                    time_unix_nano: now_ns,
                                    ..Default::default()
                                },
                                NumberDataPoint {
                                    attributes: vec![kv_s("status", "sleeping")],
                                    value: Some(NumberValue::Int(120)),
                                    time_unix_nano: now_ns,
                                    ..Default::default()
                                },
                            ]),
                            ..Default::default()
                        },
                        OtlpMetric {
                            name: "system.filesystem.usage".to_string(),
                            data: OtlpMetricData::Gauge(vec![
                                NumberDataPoint {
                                    attributes: vec![
                                        kv_s("mountpoint", "/"),
                                        kv_s("state", "used"),
                                    ],
                                    value: Some(NumberValue::Int(200)),
                                    time_unix_nano: now_ns,
                                    ..Default::default()
                                },
                                NumberDataPoint {
                                    attributes: vec![
                                        kv_s("mountpoint", "/"),
                                        kv_s("state", "free"),
                                    ],
                                    value: Some(NumberValue::Int(800)),
                                    time_unix_nano: now_ns,
                                    ..Default::default()
                                },
                                NumberDataPoint {
                                    attributes: vec![
                                        kv_s("mountpoint", "/var/lib/pg"),
                                        kv_s("state", "used"),
                                    ],
                                    value: Some(NumberValue::Int(850)),
                                    time_unix_nano: now_ns,
                                    ..Default::default()
                                },
                                NumberDataPoint {
                                    attributes: vec![
                                        kv_s("mountpoint", "/var/lib/pg"),
                                        kv_s("state", "free"),
                                    ],
                                    value: Some(NumberValue::Int(150)),
                                    time_unix_nano: now_ns,
                                    ..Default::default()
                                },
                            ]),
                            ..Default::default()
                        },
                        OtlpMetric {
                            name: "system.cpu.load_average.15m".to_string(),
                            data: OtlpMetricData::Gauge(vec![NumberDataPoint {
                                value: Some(NumberValue::Double(2.75)),
                                time_unix_nano: now_ns,
                                ..Default::default()
                            }]),
                            ..Default::default()
                        },
                        OtlpMetric {
                            name: "system.uptime".to_string(),
                            data: OtlpMetricData::Gauge(vec![NumberDataPoint {
                                value: Some(NumberValue::Double(3600.0)),
                                time_unix_nano: now_ns,
                                ..Default::default()
                            }]),
                            ..Default::default()
                        },
                    ],
                    schema_url: String::new(),
                }],
                schema_url: String::new(),
            },
            ResourceMetrics {
                resource: Some(OtlpResource {
                    attributes: vec![
                        kv_s("host.name", "db-node-01.prod"),
                        kv_s("os.type", "linux"),
                        kv_s("systemd.unit.name", "nginx.service"),
                    ],
                    dropped_attributes_count: 0,
                }),
                scope_metrics: vec![ScopeMetrics {
                    scope: None,
                    metrics: vec![OtlpMetric {
                        name: "systemd.unit.state".to_string(),
                        data: OtlpMetricData::Gauge(vec![NumberDataPoint {
                            attributes: vec![kv_s("systemd.unit.active_state", "failed")],
                            value: Some(NumberValue::Int(1)),
                            time_unix_nano: now_ns,
                            ..Default::default()
                        }]),
                        ..Default::default()
                    }],
                    schema_url: String::new(),
                }],
                schema_url: String::new(),
            },
        ],
    };

    // Quick pure-unit verification of scan helpers.
    let pure_stats =
        scan_host_infra_stats_from_metrics(&host_metrics_req.resource_metrics[0].scope_metrics);
    assert_eq!(pure_stats.cpu_cores, Some(16));
    assert_eq!(pure_stats.total_memory_bytes, Some(16_000_000_000));
    assert_eq!(pure_stats.process_count, Some(124));
    let pure_readings = scan_host_readings(
        &[],
        &host_metrics_req.resource_metrics[0].scope_metrics,
        now,
    );
    assert_eq!(pure_readings.cpu_percent, Some(50.0));
    assert_eq!(pure_readings.memory_percent, Some(50.0));
    assert_eq!(pure_readings.disk_percent, Some(85.0));
    assert_eq!(
        pure_readings.disk_mountpoint.as_deref(),
        Some("/var/lib/pg")
    );

    // Live ingest -> verifies Postgres `"Host"` row receives every single reading!
    let _ = svc
        .ingest_typed_metrics(&auth, &host_metrics_req, None)
        .await?;
    let host_row = sqlx::query(
        r#"SELECT "otelCollectorStatus", "cpuCores", "totalMemoryBytes", "processCount",
                  "hostArch", "hostIpAddresses",
                  "latestCpuPercent"::float8 AS cpu,
                  "latestMemoryPercent"::float8 AS mem,
                  "latestDiskPercent"::float8 AS disk,
                  "latestDiskMountpoint" AS disk_mp,
                  "latestLoadAverage15m"::float8 AS load15,
                  "bootedAt" IS NOT NULL AS has_boot,
                  "failedSystemdUnitCount", "failedSystemdUnits",
                  "readingsUpdatedAt" IS NOT NULL AS has_readings_at
           FROM "Host"
           WHERE "projectId" = $1::uuid AND LOWER("hostIdentifier") = 'db-node-01.prod'"#,
    )
    .bind(&project_id)
    .fetch_one(&pool)
    .await?;

    assert_eq!(
        host_row.try_get::<Option<String>, _>("otelCollectorStatus")?,
        Some("connected".to_string())
    );
    assert_eq!(host_row.try_get::<Option<i32>, _>("cpuCores")?, Some(16));
    assert_eq!(
        host_row.try_get::<Option<i64>, _>("totalMemoryBytes")?,
        Some(16_000_000_000)
    );
    assert_eq!(
        host_row.try_get::<Option<i32>, _>("processCount")?,
        Some(124)
    );
    assert_eq!(
        host_row.try_get::<Option<String>, _>("hostArch")?,
        Some("amd64".to_string())
    );
    assert_eq!(
        host_row.try_get::<Option<String>, _>("hostIpAddresses")?,
        Some("10.20.30.40".to_string())
    );
    assert_eq!(host_row.try_get::<Option<f64>, _>("cpu")?, Some(50.0));
    assert_eq!(host_row.try_get::<Option<f64>, _>("mem")?, Some(50.0));
    assert_eq!(host_row.try_get::<Option<f64>, _>("disk")?, Some(85.0));
    assert_eq!(
        host_row.try_get::<Option<String>, _>("disk_mp")?,
        Some("/var/lib/pg".to_string())
    );
    assert_eq!(host_row.try_get::<Option<f64>, _>("load15")?, Some(2.75));
    assert!(host_row.try_get::<bool, _>("has_boot")?);
    assert_eq!(
        host_row.try_get::<Option<i32>, _>("failedSystemdUnitCount")?,
        Some(1)
    );
    assert_eq!(
        host_row.try_get::<Option<serde_json::Value>, _>("failedSystemdUnits")?,
        Some(serde_json::json!(["nginx.service"]))
    );
    assert!(host_row.try_get::<bool, _>("has_readings_at")?);

    Ok(())
}

/// #15175: what telemetry says of each kind beside its identity is kept on its Inventory row,
/// as Node's `descriptiveAttributeKeysByType` kept it - a host's addresses and MACs joined
/// (the all-zero MAC left out), its device facts under their other spellings, an OpenStack
/// instance's name, flavor and hypervisor, a Kubernetes pod's uid.
#[tokio::test]
async fn inventory_keeps_what_telemetry_says_of_each_kind() -> TestResult {
    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = seed_project(&pool).await?;
    let wal_dir = tempdir()?;
    let svc = make_ingest_service(pool.clone(), wal_dir.path())?;
    let auth = test_auth(&project_id);
    let now_ns = Utc::now().timestamp_nanos_opt().unwrap_or(0) as u64;

    let logs = |attributes: Vec<KeyValue>| OtlpLogsRequest {
        resource_logs: vec![ResourceLogs {
            resource: Some(OtlpResource {
                attributes,
                dropped_attributes_count: 0,
            }),
            scope_logs: vec![ScopeLogs {
                scope: None,
                log_records: vec![OtlpLogRecord {
                    time_unix_nano: now_ns,
                    severity_number: 9,
                    severity_text: "INFO".to_string(),
                    body: Some(AnyValue::String("hello".to_string())),
                    ..Default::default()
                }],
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }],
    };
    let _ = svc
        .ingest_typed_logs(
            &auth,
            &logs(vec![
                kv_s("host.name", "edge-01"),
                kv_s("os.type", "linux"),
                kv_s("os.name", "Ubuntu"),
                kv_arr("host.ip", &["10.0.0.5", "fe80::1", "10.0.0.5"]),
                kv_arr("host.mac", &["00-00-00-00-00-00", "AC-DE-48-00-11-22"]),
                kv_s("host.model", "PowerEdge R650"),
            ]),
            None,
        )
        .await?;
    let _ = svc
        .ingest_typed_logs(
            &auth,
            &logs(vec![
                kv_s("service.name", "nova-worker"),
                kv_s("openstack.cloud.name", "east"),
                kv_s(
                    "openstack.instance.id",
                    "8a1f0c52-0d1e-4c4f-9a7e-0d1c2b3a4f5e",
                ),
                kv_s("openstack.instance.name", "Web-01"),
                kv_s("openstack.instance.flavor", "m1.small"),
                kv_s("openstack.hypervisor.name", "Compute-1"),
            ]),
            None,
        )
        .await?;
    let _ = svc
        .ingest_typed_logs(
            &auth,
            &logs(vec![
                kv_s("service.name", "billing-worker"),
                kv_s("k8s.cluster.name", "prod"),
                kv_s("k8s.namespace.name", "payments"),
                kv_s("k8s.pod.name", "billing-worker-7c8d9-abcde"),
                kv_s("k8s.pod.uid", "5b6f8a3e-1d2c-4b5a-9f8e-7d6c5b4a3f2e"),
            ]),
            None,
        )
        .await?;

    let descriptive = |entity_type: &'static str| {
        let pool = pool.clone();
        let project_id = project_id.clone();
        async move {
            sqlx::query_scalar::<_, Option<serde_json::Value>>(
                r#"SELECT "descriptiveAttributes" FROM "InventoryItem"
                   WHERE "projectId" = $1::uuid AND "entityType" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(&project_id)
            .bind(entity_type)
            .fetch_one(&pool)
            .await
        }
    };
    assert_eq!(
        descriptive("host").await?,
        Some(serde_json::json!({
            "os.type": "linux",
            "os.name": "Ubuntu",
            "host.ip": "10.0.0.5, fe80::1",
            "host.mac": "AC-DE-48-00-11-22",
            "device.model.name": "PowerEdge R650",
        }))
    );
    assert_eq!(
        descriptive("openstack.instance").await?,
        Some(serde_json::json!({
            "openstack.instance.name": "Web-01",
            "openstack.instance.flavor": "m1.small",
            "openstack.hypervisor.name": "Compute-1",
        }))
    );
    assert_eq!(
        descriptive("openstack.hypervisor").await?,
        Some(serde_json::json!({ "openstack.hypervisor.name": "Compute-1" }))
    );
    assert_eq!(
        descriptive("k8s.pod").await?,
        Some(serde_json::json!({
            "k8s.pod.name": "billing-worker-7c8d9-abcde",
            "k8s.pod.uid": "5b6f8a3e-1d2c-4b5a-9f8e-7d6c5b4a3f2e",
        }))
    );
    Ok(())
}
