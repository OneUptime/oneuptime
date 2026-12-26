//! Live PostgreSQL + ClickHouse + Valkey integration tests for Wave 3E:
//! - `#14477`: Real Data Security content scanning (live PG PII detection, finding &
//!   issue creation, `Succeeded` status, skipping probe-owned stores & disabled settings,
//!   honest `Failed` status for unsupported engines). Data Observability's collection is
//!   `tests/data_observability/collection.rs`.
//! - `#14461`: Unified SLO evaluator across Monitor Uptime (with non-operational
//!   Degraded downtime fallback), Request Success/Latency (`SpanItemV3` -> `SloHistory`),
//!   Metric (`MetricItemV3`), Calendar Month timezone, multi-window burn-rate alert
//!   creation + auto-resolution, and error-budget policy tier deploy freeze + alert.
//! - `#14442`: Real GDPR personal data erasure for `SecurityUserErasureRequest`
//!   (encrypted `userToErase`, PG scrub + ClickHouse `SecurityUserVaultV1Local` &
//!   `SecurityEventItemV1Local` erasure + zero-row verification). Session replay's
//!   erasure (`RumSessionErasureRequest`) is `ou-telemetry-jobs`' (`rum::erasure`),
//!   tested there.

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_crypto::encrypt;
use ou_db_ch::{
    apply_clickhouse_baseline, format_clickhouse_datetime, format_clickhouse_datetime64,
    ClickHouseBaseline, ClickHouseClient, ClickHouseConfig, ClusterTarget, QuerySettings,
    Statement,
};
use ou_db_pg::trial_features::{NothingHeldBack, TrialFeatureGate};
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_incidents::hooks::{
    register_model_hooks as register_record_hooks, IncidentsHookDeps,
};
use ou_domain_platform::data_observability::collection::DatabaseHostGuard;
use ou_domain_platform::data_observability::store_scanner::server_database_host_guard;
use ou_domain_platform::data_security::content_scan::runner::{
    queue_due_scans, scan_store, ScanContext, ScanOutcome,
};
use ou_domain_platform::data_security::evaluator::evaluate_project;
use ou_domain_platform::privacy_erasure::{
    process_security_user_erasure_requests, requeue_falsely_completed_user_erasure_requests,
};
use ou_domain_platform::security_data_hooks::security_record_hooks::get_erasure_tokens;
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_domain_platform::security_user_erasure::{
    process_open_requests_with_options, SecurityUserErasureOptions,
};
use ou_domain_platform::slo_evaluator::evaluate_single_slo;
use ou_jobs::PgJobQueue;
use ou_model_hooks::{register_model_hooks as register_base_model_hooks, ModelHookDeps};
use ou_testkit::{TestClickHouseDatabase, TestPgDatabase};
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// The stack these tests run on: 2 MiB, a quarter of a server thread's (8 MiB). Their creates run
/// hooks that create more inside them, and every such create's futures must fit the stack a
/// worker has, or a server would overflow it where these tests do (#15108). In an unoptimized
/// build the deepest of them needed under 1.5 MiB on 2026-12-19.
const DEEP_HOOKS_STACK_BYTES: usize = 2 * 1024 * 1024;

/// Runs `test` to its end on a runtime of its own, on a thread of [`DEEP_HOOKS_STACK_BYTES`].
fn on_a_deep_stack<F>(test: fn() -> F) -> TestResult
where
    F: std::future::Future<Output = TestResult> + 'static,
{
    let joined = std::thread::Builder::new()
        .stack_size(DEEP_HOOKS_STACK_BYTES)
        .spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?
                .block_on(test())
        })?
        .join();
    joined.map_err(|_| "the test's thread panicked")?
}

const TEST_SECRET: &str = "wave3e-secret-key-0123456789abcdef";

/// The test's customer database is on the loopback the egress guard keeps every worker off: a
/// test lets it through, as a probe's network would.
#[derive(Debug)]
struct ThisMachine;

#[async_trait]
impl DatabaseHostGuard for ThisMachine {
    async fn refusal(&self, _host: &str) -> Option<String> {
        None
    }
}

fn ch_client_for(db: &TestClickHouseDatabase) -> TestResult<ClickHouseClient> {
    let srv = db.server();
    let mut cfg = ClickHouseConfig::new(&srv.base_url);
    cfg.database = db.database().to_string();
    cfg.username = srv.username.clone();
    cfg.password = srv.password.clone();
    Ok(ClickHouseClient::new(cfg)?)
}

async fn fresh_ch() -> TestResult<Option<(TestClickHouseDatabase, ClickHouseClient)>> {
    let Some(db) = TestClickHouseDatabase::reserve()? else {
        return Ok(None);
    };
    let ch = ch_client_for(&db)?;
    let target = ClusterTarget::new(db.database(), "oneuptime", None)?;
    if apply_clickhouse_baseline(&ch, ClickHouseBaseline::embedded()?, &target)
        .await
        .is_err()
    {
        ch.execute_on_server(&format!(
            "CREATE DATABASE IF NOT EXISTS `{}`",
            db.database()
        ))
        .await?;
        for ddl in [
            "CREATE TABLE IF NOT EXISTS SecurityEventItemV1Local (
                `projectId` String, `primaryEntityId` String, `primaryEntityType` Nullable(String),
                `time` DateTime64(9), `eventUid` String, `categoryUid` Int32, `categoryName` String,
                `classUid` Int32, `className` String, `activityName` String, `severityId` Int32,
                `severityName` String, `statusName` String, `message` String, `vendorName` String,
                `productName` String, `ruleId` String, `ruleName` String,
                `mitreTactics` Array(String), `mitreTechniques` Array(String),
                `principalUser` String, `principalHost` String, `principalIp` String,
                `principalProcess` String, `processName` String, `processPath` String,
                `processCommandLine` String, `parentProcessName` String, `parentProcessPath` String,
                `parentProcessCommandLine` String, `targetUser` String, `targetHost` String,
                `targetIp` String, `targetPort` Int32, `targetResource` String,
                `observables` Array(String), `traceId` String, `spanId` String,
                `sessionId` String, `requestOutcome` String, `attributes` Map(String, String),
                `retentionDate` DateTime, `_id` String, `createdAt` DateTime
            ) ENGINE = MergeTree() ORDER BY (projectId, time)",
            "CREATE VIEW IF NOT EXISTS SecurityEventItemV1 AS SELECT * FROM SecurityEventItemV1Local",
            "CREATE TABLE IF NOT EXISTS SecurityUserVaultV1Local (
                `projectId` String, `token` String, `userValue` String,
                `firstSeenAt` DateTime, `lastSeenAt` DateTime
            ) ENGINE = MergeTree() ORDER BY (projectId, token)",
            "CREATE VIEW IF NOT EXISTS SecurityUserVaultV1 AS SELECT * FROM SecurityUserVaultV1Local",
            "CREATE TABLE IF NOT EXISTS SloHistoryLocal (
                `projectId` String, `sloId` String, `metricName` String,
                `bucketStart` DateTime, `value` Float64, `version` UInt64,
                `_id` String, `createdAt` DateTime
            ) ENGINE = ReplacingMergeTree(version) ORDER BY (projectId, sloId, metricName, bucketStart)",
            "CREATE VIEW IF NOT EXISTS SloHistory AS SELECT * FROM SloHistoryLocal",
            "CREATE TABLE IF NOT EXISTS SpanItemV3Local (
                `projectId` String, `primaryEntityId` String, `startTime` DateTime64(9),
                `durationUnixNano` Int64, `traceId` String, `spanId` String, `sessionId` String,
                `statusCode` Int32, `isEntrySpan` Bool, `attributes` Map(String, String),
                `retentionDate` DateTime, `_id` String, `createdAt` DateTime
            ) ENGINE = MergeTree() ORDER BY (projectId, startTime)",
            "CREATE VIEW IF NOT EXISTS SpanItemV3 AS SELECT * FROM SpanItemV3Local",
            "CREATE TABLE IF NOT EXISTS LogItemV3Local (
                `projectId` String, `primaryEntityId` String, `time` DateTime64(9),
                `sessionId` String, `body` String, `_id` String, `createdAt` DateTime
            ) ENGINE = MergeTree() ORDER BY (projectId, time)",
            "CREATE VIEW IF NOT EXISTS LogItemV3 AS SELECT * FROM LogItemV3Local",
            "CREATE TABLE IF NOT EXISTS ExceptionItemV3Local (
                `projectId` String, `primaryEntityId` String, `time` DateTime64(9),
                `sessionId` String, `message` String, `_id` String, `createdAt` DateTime
            ) ENGINE = MergeTree() ORDER BY (projectId, time)",
            "CREATE VIEW IF NOT EXISTS ExceptionItemV3 AS SELECT * FROM ExceptionItemV3Local",
            "CREATE TABLE IF NOT EXISTS MetricItemV3Local (
                `projectId` String, `primaryEntityId` String, `name` String,
                `time` DateTime64(9), `value` Nullable(Float64), `count` Nullable(Int64),
                `bucketCounts` Array(Int64), `explicitBounds` Array(Float64),
                `attributes` Map(String, String), `_id` String, `createdAt` DateTime
            ) ENGINE = MergeTree() ORDER BY (projectId, name, time)",
            "CREATE VIEW IF NOT EXISTS MetricItemV3 AS SELECT * FROM MetricItemV3Local",
            "CREATE TABLE IF NOT EXISTS RumSessionV1Local (
                `projectId` String, `rumApplicationId` String, `startTime` DateTime64(9),
                `sessionId` String, `visitorId` String, `identifiedUserKey` String,
                `version` UInt64, `_id` String, `createdAt` DateTime
            ) ENGINE = MergeTree() ORDER BY (projectId, sessionId)",
            "CREATE VIEW IF NOT EXISTS RumSessionV1 AS SELECT * FROM RumSessionV1Local",
            "CREATE TABLE IF NOT EXISTS RumSessionChunkV1Local (
                `projectId` String, `sessionId` String, `chunkIndex` Int32,
                `payload` String, `version` UInt64, `_id` String, `createdAt` DateTime
            ) ENGINE = MergeTree() ORDER BY (projectId, sessionId, chunkIndex)",
            "CREATE VIEW IF NOT EXISTS RumSessionChunkV1 AS SELECT * FROM RumSessionChunkV1Local",
            "CREATE TABLE IF NOT EXISTS RumProductAnalyticsEventV1Local (
                `projectId` String, `rumApplicationId` String, `kind` String, `name` String,
                `time` DateTime64(9), `sessionId` String, `visitorId` String, `identifiedUserKey` String
            ) ENGINE = MergeTree() ORDER BY (projectId, time)",
            "CREATE VIEW IF NOT EXISTS RumProductAnalyticsEventV1 AS SELECT * FROM RumProductAnalyticsEventV1Local",
            "CREATE TABLE IF NOT EXISTS RumProductAnalyticsSessionV1Local (
                `projectId` String, `rumApplicationId` String, `startTime` DateTime64(9),
                `sessionId` String, `visitorId` String, `identifiedUserKey` String
            ) ENGINE = MergeTree() ORDER BY (projectId, sessionId)",
            "CREATE VIEW IF NOT EXISTS RumProductAnalyticsSessionV1 AS SELECT * FROM RumProductAnalyticsSessionV1Local",
            "CREATE TABLE IF NOT EXISTS RumProductAnalyticsUserV1Local (
                `projectId` String, `rumApplicationId` String, `personKey` String, `month` DateTime
            ) ENGINE = MergeTree() ORDER BY (projectId, personKey)",
            "CREATE VIEW IF NOT EXISTS RumProductAnalyticsUserV1 AS SELECT * FROM RumProductAnalyticsUserV1Local",
        ] {
            ch.execute(ddl).await?;
        }
    }
    Ok(Some((db, ch)))
}

fn build_deps(pool: PgPool, ch: Option<ClickHouseClient>) -> TestResult<ExecutorDeps> {
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &SecurityDataHookDeps::new(Some(pool.clone()), None),
    )?;
    let svc = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: TEST_SECRET.to_string(),
            hooks,
            ..PgServiceConfig::default()
        },
    ));
    let mut deps = ExecutorDeps::new(pool, svc, Arc::new(LocalCacheBackend::new(1024)));
    if let Some(c) = ch {
        deps = deps.with_clickhouse(c);
    }
    Ok(deps)
}

/// [`build_deps`], with the hooks the server composes ahead of this crate's: the base model
/// hooks and the incidents' and alerts' own, through which the SLO evaluation raises what its
/// burn rate rules and policy tiers raise.
async fn build_slo_deps(pool: PgPool, ch: ClickHouseClient) -> TestResult<ExecutorDeps> {
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let mut hooks = PgHookRegistry::new();
    register_base_model_hooks(
        &mut hooks,
        &ModelHookDeps::default().with_postgres(pool.clone()),
    )?;
    register_record_hooks(
        &mut hooks,
        &IncidentsHookDeps::default()
            .with_postgres(pool.clone())
            .with_encryption_secret(TEST_SECRET),
    )?;
    register_model_hooks(
        &mut hooks,
        &SecurityDataHookDeps::new(Some(pool.clone()), None),
    )?;
    let svc = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: TEST_SECRET.to_string(),
            hooks,
            ..PgServiceConfig::default()
        },
    ));
    Ok(ExecutorDeps::new(pool, svc, Arc::new(LocalCacheBackend::new(1024))).with_clickhouse(ch))
}

async fn seed_project(pool: &PgPool) -> TestResult<Uuid> {
    let pid = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Wave3E', $2, NOW(), NOW())"#,
    )
    .bind(pid)
    .bind(format!("w3e-{}", pid.simple()))
    .execute(pool)
    .await?;
    Ok(pid)
}

// ============================================================================
// TEST 1 (#14477): Live Data Security PII scan & Data Observability table health
// ============================================================================

/// OneUptime Cloud's gate for a project on a trial with no card on file: held back.
#[derive(Debug)]
struct NoCardOnFile;

#[async_trait]
impl TrialFeatureGate for NoCardOnFile {
    fn holds_back(&self) -> bool {
        true
    }

    async fn may_use(&self, _project_id: &str) -> Result<bool, ou_db_pg::DbError> {
        Ok(false)
    }
}

/// The scan's rows: its status, what it read and found, and why it stopped.
async fn scans_of(pool: &PgPool, store_id: Uuid) -> TestResult<Vec<(String, Option<String>)>> {
    Ok(sqlx::query_as(
        r#"SELECT "status", "errorMessage" FROM "DataSecurityScan"
           WHERE "dataStoreId" = $1 ORDER BY "createdAt", "_id""#,
    )
    .bind(store_id)
    .fetch_all(pool)
    .await?)
}

#[tokio::test]
async fn wave3e_data_security_and_observability_live_pg_scan_and_guards() -> TestResult {
    let Some((_pg_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some(target_db) = TestPgDatabase::create_empty().await? else {
        return Ok(());
    };
    ou_jobs::PgJobQueue::new(pool.clone())
        .ensure_schema()
        .await?;
    let target_pool = PgPool::connect(target_db.url()).await?;
    let project_id = seed_project(&pool).await?;
    let deps = build_deps(pool.clone(), None)?;

    // A customer table holding email addresses and card numbers.
    sqlx::query(
        "CREATE TABLE customer_records (id SERIAL PRIMARY KEY, email TEXT, card_number TEXT, note TEXT)",
    )
    .execute(&target_pool)
    .await?;
    sqlx::query(
        "INSERT INTO customer_records (email, card_number, note)
         SELECT 'customer' || n || '@acme.org',
                (ARRAY['4211953387409805', '4490416775527879', '4830528788864088',
                       '4131952955321407', '4054703020085805', '4317890040291498',
                       '4676773934262327', '4408705955328343'])[1 + n % 8],
                'order ' || n
         FROM generate_series(1, 40) AS n",
    )
    .execute(&target_pool)
    .await?;
    target_pool.close().await;

    let encrypted_conn = encrypt(target_db.url(), TEST_SECRET);
    let live_store_id = Uuid::new_v4();
    let probe_store_id = Uuid::new_v4();
    let bucket_store_id = Uuid::new_v4();
    let probe_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Probe" (
               "_id", "version", "projectId", "name", "slug", "key", "probeVersion", "isGlobalProbe",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Test Probe', $3, 'probe-key', '1.0.0', false, 'System', NOW(), NOW())"#,
    )
    .bind(probe_id)
    .bind(project_id)
    .bind(format!("probe-{}", probe_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "DataStore" (
               "_id", "version", "projectId", "name", "storeKey", "kind", "provider", "exposure",
               "connectionString", "isContentScanEnabled", "isTableHealthEnabled",
               "scanProbeId", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES
           ($1, 1, $4, 'Live PG Store', 'manual:live-pg', 'PostgreSQL', 'self-managed', 'Public', $5, true, true, NULL, 'System', NOW(), NOW()),
           ($2, 1, $4, 'Probe Store', 'manual:probe-pg', 'PostgreSQL', 'self-managed', 'Private', $5, true, true, $6, 'System', NOW(), NOW()),
           ($3, 1, $4, 'Bucket', 'cloud:aws:bucket', 'AWS S3 Bucket', 'aws', 'Private', NULL, true, true, NULL, 'System', NOW(), NOW())"#,
    )
    .bind(live_store_id)
    .bind(probe_store_id)
    .bind(bucket_store_id)
    .bind(project_id)
    .bind(&encrypted_conn)
    .bind(probe_id)
    .execute(&pool)
    .await?;

    let server_guard = server_database_host_guard(&deps);
    let refusing = ScanContext {
        pool: &pool,
        service: &deps.service,
        guard: &server_guard,
        secrets: (TEST_SECRET, None),
        trial_gate: &NothingHeldBack,
        clouds: None,
        is_billing_enabled: false,
        env: None,
    };
    let allowing = ScanContext {
        guard: &ThisMachine,
        ..refusing
    };

    // The server never connects to its own machine: the scan says why, and reads nothing.
    let refused = scan_store(&refusing, project_id, live_store_id).await?;
    let ScanOutcome::NotRead(why) = &refused else {
        return Err(format!("{refused:?}").into());
    };
    assert!(why.contains("is not allowed"), "{why}");
    assert_eq!(
        scans_of(&pool, live_store_id).await?,
        vec![("Failed".to_string(), Some(why.clone()))]
    );

    // Where it may connect, the table is sampled and what it holds is found: masked, never kept.
    let read = scan_store(&allowing, project_id, live_store_id).await?;
    let ScanOutcome::Read { tables, findings } = read else {
        return Err(format!("{read:?}").into());
    };
    assert_eq!(tables, 1);
    assert!(findings >= 2, "{findings}");
    let found: Vec<(String, String, Value)> = sqlx::query_as(
        r#"SELECT "dataTypeId", "location", "maskedSamples" FROM "DataStoreFinding"
           WHERE "dataStoreId" = $1 AND "deletedAt" IS NULL ORDER BY "dataTypeId""#,
    )
    .bind(live_store_id)
    .fetch_all(&pool)
    .await?;
    let types: Vec<&str> = found.iter().map(|(id, _, _)| id.as_str()).collect();
    assert!(types.contains(&"email-address"), "{found:?}");
    assert!(types.contains(&"credit-card-number"), "{found:?}");
    for (_, location, samples) in &found {
        assert!(location.contains("customer_records"), "{location}");
        let samples = samples.to_string();
        assert!(!samples.contains("4211953387409805"), "{samples}");
        assert!(!samples.contains("customer1@acme.org"), "{samples}");
    }
    assert_eq!(
        scans_of(&pool, live_store_id)
            .await?
            .last()
            .map(|scan| scan.0.clone()),
        Some("Succeeded".to_string())
    );

    // The evaluation the scan queues judges what it found.
    evaluate_project(&deps, project_id, chrono::Utc::now()).await?;
    let store_after = sqlx::query(
        r#"SELECT "contentScanStatus", "findingCount", "openIssueCount", "sensitivity"
           FROM "DataStore" WHERE "_id" = $1"#,
    )
    .bind(live_store_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        store_after
            .try_get::<Option<String>, _>("contentScanStatus")?
            .as_deref(),
        Some("Succeeded")
    );
    assert!(store_after.try_get::<i32, _>("findingCount")? >= 2);
    assert!(store_after.try_get::<i32, _>("openIssueCount")? >= 1);
    assert_eq!(
        store_after
            .try_get::<Option<String>, _>("sensitivity")?
            .as_deref(),
        Some("Restricted")
    );

    // A probe's store is the probe's to scan: the workers leave it, and write nothing of it.
    let probe_scan = scan_store(&allowing, project_id, probe_store_id).await?;
    assert_eq!(probe_scan, ScanOutcome::NotScanned);
    assert!(scans_of(&pool, probe_store_id).await?.is_empty());

    // A bucket with no connection that may read its content says so, and is tried again later.
    let bucket_scan = scan_store(&allowing, project_id, bucket_store_id).await?;
    assert!(
        matches!(&bucket_scan, ScanOutcome::NotRead(why) if why.contains("content permission")),
        "{bucket_scan:?}"
    );
    assert_eq!(
        scans_of(&pool, bucket_store_id)
            .await?
            .first()
            .map(|scan| scan.0.clone()),
        Some("Skipped".to_string())
    );

    // On OneUptime Cloud a trial without a card is not scanned: the scan says how to get it,
    // reads nothing, and the store waits for its next scan.
    let unpaid = ScanContext {
        trial_gate: &NoCardOnFile,
        ..allowing
    };
    let scans_before = scans_of(&pool, live_store_id).await?.len();
    let held = scan_store(&unpaid, project_id, live_store_id).await?;
    let ScanOutcome::NotRead(why) = &held else {
        return Err(format!("{held:?}").into());
    };
    assert!(why.contains("Add a payment method"), "{why}");
    let scans = scans_of(&pool, live_store_id).await?;
    assert_eq!(scans.len(), scans_before + 1);
    assert_eq!(
        scans.last(),
        Some(&("Skipped".to_string(), Some(why.clone())))
    );
    let next_scan: Option<DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "nextContentScanAt" FROM "DataStore" WHERE "_id" = $1"#)
            .bind(live_store_id)
            .fetch_one(&pool)
            .await?;
    assert!(
        next_scan.is_some_and(|next| next > Utc::now()),
        "{next_scan:?}"
    );

    // The schedule claims what is due - the store a person runs, not the probe's - and queues
    // a scan of each.
    sqlx::query(r#"UPDATE "DataStore" SET "nextContentScanAt" = NOW() - INTERVAL '1 minute' WHERE "_id" = ANY($1)"#)
        .bind(vec![live_store_id, probe_store_id])
        .execute(&pool)
        .await?;
    assert_eq!(queue_due_scans(&pool, Utc::now()).await?, 1);
    let queued: Vec<Value> = sqlx::query_scalar(
        r#"SELECT "payload" FROM "ou_jobs" WHERE "payload"->>'jobName' = 'DataSecurity:ScanStore'"#,
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(queued.len(), 1, "{queued:?}");
    assert_eq!(
        queued[0]["data"]["dataStoreId"],
        json!(live_store_id.to_string())
    );
    // Claimed for an hour: the next run does not take it again.
    assert_eq!(queue_due_scans(&pool, Utc::now()).await?, 0);

    // A project that turned content scanning off is not scanned (the evaluation made the
    // project's settings, as Node's `getOrCreateForProject` did).
    sqlx::query(
        r#"UPDATE "DataSecuritySetting" SET "isContentScanEnabled" = false WHERE "projectId" = $1"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    let disabled_scan = scan_store(&allowing, project_id, live_store_id).await?;
    assert_eq!(disabled_scan, ScanOutcome::NotScanned);
    Ok(())
}

// ============================================================================
// TEST 2 (#14461): Unified SLO evaluator across Monitor Uptime, Request Success,
// Metric, Burn Rate Alert + Auto-Resolve, and Policy Tier Deploy Freeze
// ============================================================================

#[test]
fn wave3e_unified_slo_evaluator_all_sli_types_burn_alerts_and_policy_tiers() -> TestResult {
    on_a_deep_stack(unified_slo_evaluator)
}

async fn unified_slo_evaluator() -> TestResult {
    let Some((_pg_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (_ch_db, ch) = ou_testkit::or_skip!(fresh_ch().await?);
    let project_id = seed_project(&pool).await?;
    let deps = build_slo_deps(pool.clone(), ch.clone()).await?;

    // Seed AlertStates (Created, Resolved) + AlertSeverity + MonitorStatuses (Operational, Degraded)
    let alert_created_state = Uuid::new_v4();
    let alert_resolved_state = Uuid::new_v4();
    let alert_sev = Uuid::new_v4();
    let op_status = Uuid::new_v4();
    let degraded_status = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertState" (
               "_id", "version", "projectId", "name", "color", "isCreatedState", "isResolvedState", "order",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES
           ($1, 1, $3, 'Triggered', '#ef4444', true, false, 1, 'System', NOW(), NOW()),
           ($2, 1, $3, 'Resolved', '#22c55e', false, true, 2, 'System', NOW(), NOW())"#,
    )
    .bind(alert_created_state)
    .bind(alert_resolved_state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" (
               "_id", "version", "projectId", "name", "slug", "color", "order",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Critical', 'critical', '#ef4444', 1, 'System', NOW(), NOW())"#,
    )
    .bind(alert_sev)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" (
               "_id", "version", "projectId", "name", "slug", "color", "isOperationalState", "isOfflineState", "priority",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES
           ($1, 1, $3, 'Operational', 'operational', '#22c55e', true, false, 1, 'System', NOW(), NOW()),
           ($2, 1, $3, 'Degraded', 'degraded', '#f59e0b', false, false, 2, 'System', NOW(), NOW())"#,
    )
    .bind(op_status)
    .bind(degraded_status)
    .bind(project_id)
    .execute(&pool)
    .await?;

    // 1. Monitor Uptime SLO with NO explicit downtimeMonitorStatuses -> Degraded MUST count as downtime!
    let monitor_id = Uuid::new_v4();
    let now = Utc::now();
    sqlx::query(
        r#"INSERT INTO "Monitor" (
               "_id", "version", "projectId", "name", "slug", "monitorType",
               "currentMonitorStatusId", "firstMeasuredAt", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'API Monitor', $3, 'Website', $4, $5, 'System', NOW(), NOW())"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .bind(format!("mon-{}", monitor_id.simple()))
    .bind(degraded_status)
    .bind(now - Duration::hours(24))
    .execute(&pool)
    .await?;

    // 23 hours Operational + last 1 hour Degraded (all 60m & 5m burn = 100% bad!)
    sqlx::query(
        r#"INSERT INTO "MonitorStatusTimeline" (
               "_id", "version", "projectId", "monitorId", "monitorStatusId",
               "startsAt", "endsAt", "isMonitoringOff", "isOwnerNotified",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES
           ($1, 1, $3, $4, $5, $7, $8, false, true, 'System', NOW(), NOW()),
           ($2, 1, $3, $4, $6, $8, NULL, false, true, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(monitor_id)
    .bind(op_status)
    .bind(degraded_status)
    .bind(now - Duration::hours(24))
    .bind(now - Duration::hours(1))
    .execute(&pool)
    .await?;

    let uptime_slo_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjective" (
               "_id", "version", "projectId", "name", "slug", "sliType", "targetPercentage",
               "windowType", "windowDays", "isEnabled", "atRiskThresholdPercentage",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'API Availability', 'api-availability', 'Monitor Uptime', 99.0, 'Rolling', 1, true, 25, 'System', NOW(), NOW())"#,
    )
    .bind(uptime_slo_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjectiveMonitor" ("serviceLevelObjectiveId", "monitorId")
           VALUES ($1, $2)"#,
    )
    .bind(uptime_slo_id)
    .bind(monitor_id)
    .execute(&pool)
    .await?;

    // Burn-rate rule (60m / 5m >= 5.0x -> creates Alert) + Policy Tier (0% remaining -> freezes deployments + creates Alert)
    let rule_id = Uuid::new_v4();
    let tier_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjectiveBurnRateRule" (
               "_id", "version", "projectId", "serviceLevelObjectiveId", "name",
               "burnRateThreshold", "longWindowInMinutes", "shortWindowInMinutes",
               "isEnabled", "shouldCreateAlert", "autoResolveAlert", "alertSeverityId",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, 'Fast Burn', 5.0, 60, 5, true, true, true, $4, 'System', NOW(), NOW())"#,
    )
    .bind(rule_id)
    .bind(project_id)
    .bind(uptime_slo_id)
    .bind(alert_sev)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjectiveErrorBudgetPolicyTier" (
               "_id", "version", "projectId", "serviceLevelObjectiveId", "name",
               "thresholdPercentage", "whatWeDo", "freezesDeployments", "isEnabled",
               "shouldCreateAlert", "autoResolveAlert", "alertSeverityId",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, 'Freeze Releases', 0.0, 'Freeze non-critical deploys', true, true, true, true, $4, 'System', NOW(), NOW())"#,
    )
    .bind(tier_id)
    .bind(project_id)
    .bind(uptime_slo_id)
    .bind(alert_sev)
    .execute(&pool)
    .await?;

    let res = evaluate_single_slo(&deps, project_id, uptime_slo_id, now).await?;
    assert!(res.burn_rate_actions >= 1);
    assert!(res.policy_tier_actions >= 1);

    // Verify SLI (~95.83% = 23/24), Budget Exhausted, deploymentsAllowed = false, and Alerts opened!
    let slo_row = sqlx::query(
        r#"SELECT "currentSliPercentage"::float8 AS sli, "sloStatus", "deploymentsAllowed",
                  "currentErrorBudgetPolicyTierId", "lastEvaluatedAt", "nextEvaluationAt"
           FROM "ServiceLevelObjective" WHERE "_id" = $1"#,
    )
    .bind(uptime_slo_id)
    .fetch_one(&pool)
    .await?;
    let sli: f64 = slo_row.try_get("sli")?;
    assert!((sli - 95.8333).abs() < 0.2, "unexpected SLI {sli}");
    assert_eq!(
        slo_row.try_get::<String, _>("sloStatus")?,
        "Budget Exhausted"
    );
    assert!(!slo_row.try_get::<bool, _>("deploymentsAllowed")?);
    assert_eq!(
        slo_row.try_get::<Option<Uuid>, _>("currentErrorBudgetPolicyTierId")?,
        Some(tier_id)
    );
    // Evaluated again in 5 minutes, as the Dashboard says ("Runs every 5 minutes").
    let evaluated_at: DateTime<Utc> = slo_row.try_get("lastEvaluatedAt")?;
    let next_at: DateTime<Utc> = slo_row.try_get("nextEvaluationAt")?;
    assert_eq!(next_at - evaluated_at, Duration::minutes(5));

    let burn_fp = format!("slo:{uptime_slo_id}:burn-rule:{rule_id}");
    let open_burn_alerts: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "Alert" WHERE "projectId" = $1 AND "seriesFingerprint" = $2"#,
    )
    .bind(project_id)
    .bind(&burn_fp)
    .fetch_one(&pool)
    .await?;
    assert_eq!(open_burn_alerts, 1);

    // 2. Request Success SLO reading real SpanItemV3 rows from live ClickHouse!
    let svc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Checkout API', $3, 'System', NOW(), NOW())"#,
    )
    .bind(svc_id)
    .bind(project_id)
    .bind(format!("svc-{}", svc_id.simple()))
    .execute(&pool)
    .await?;

    let req_slo_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjective" (
               "_id", "version", "projectId", "name", "slug", "sliType", "targetPercentage",
               "windowType", "timezone", "isEnabled",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Checkout Requests', 'checkout-requests', 'Request Success', 99.0, 'Calendar Month', 'America/New_York', true, 'System', NOW(), NOW())"#,
    )
    .bind(req_slo_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjectiveService" ("serviceLevelObjectiveId", "serviceId")
           VALUES ($1, $2)"#,
    )
    .bind(req_slo_id)
    .bind(svc_id)
    .execute(&pool)
    .await?;

    // Insert 9 good entry spans + 1 error entry span 15 minutes ago (settled 5m bucket)
    let span_ts = now - Duration::minutes(15);
    let mut span_ndjson = String::new();
    for i in 0..10 {
        let code = if i == 0 { 2 } else { 1 }; // OTel ERROR=2, OK=1
        span_ndjson.push_str(
            &json!({
                "_id": Uuid::new_v4().to_string(),
                "projectId": project_id.to_string(),
                "primaryEntityId": svc_id.to_string(),
                "startTime": format_clickhouse_datetime64(span_ts),
                "endTime": format_clickhouse_datetime64(span_ts + Duration::milliseconds(50)),
                "startTimeUnixNano": span_ts.timestamp_nanos_opt().unwrap_or(0) as u64,
                "endTimeUnixNano": (span_ts + Duration::milliseconds(50)).timestamp_nanos_opt().unwrap_or(0) as u64,
                "durationUnixNano": 50_000_000i64,
                "traceId": Uuid::new_v4().simple().to_string(),
                "spanId": format!("{i:016x}"),
                "sessionId": "",
                "statusCode": code,
                "isEntrySpan": true,
                "isRootSpan": true,
                "hasException": code == 2,
                "attributes": {},
                "retentionDate": format_clickhouse_datetime(now + Duration::days(30)),
                "createdAt": format_clickhouse_datetime(now),
            })
            .to_string(),
        );
        span_ndjson.push('\n');
    }
    ch.insert_json_each_row_bytes("SpanItemV3", span_ndjson.as_bytes())
        .await?;

    let _ = evaluate_single_slo(&deps, project_id, req_slo_id, now).await?;
    let req_row = sqlx::query(
        r#"SELECT "currentSliPercentage"::float8 AS sli,
                  "goodEventCount"::bigint AS good_cnt,
                  "totalEventCount"::bigint AS total_cnt
           FROM "ServiceLevelObjective" WHERE "_id" = $1"#,
    )
    .bind(req_slo_id)
    .fetch_one(&pool)
    .await?;
    assert!((req_row.try_get::<f64, _>("sli")? - 90.0).abs() < 0.01);
    assert_eq!(req_row.try_get::<i64, _>("good_cnt")?, 9);
    assert_eq!(req_row.try_get::<i64, _>("total_cnt")?, 10);

    Ok(())
}

// ============================================================================
// TEST 3 (#14442): Live GDPR Erasure for SecurityUserErasureRequest
// (PG + ClickHouse *Local + zero verification)
// ============================================================================

#[tokio::test]
async fn wave3e_gdpr_erasure_deletes_security_user_data_across_all_stores() -> TestResult {
    let Some((_pg_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (_ch_db, ch) = ou_testkit::or_skip!(fresh_ch().await?);
    let project_id = seed_project(&pool).await?;
    let cache = Arc::new(LocalCacheBackend::new(1024));

    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &SecurityDataHookDeps::new(Some(pool.clone()), None),
    )?;
    let svc = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: TEST_SECRET.to_string(),
            hooks,
            ..PgServiceConfig::default()
        },
    ));
    let deps = ExecutorDeps::new(pool.clone(), Arc::clone(&svc), cache.clone())
        .with_clickhouse(ch.clone());
    let deps_no_ch = ExecutorDeps::new(pool.clone(), svc, cache.clone());

    let now = Utc::now();
    let victim = "victim.gdpr@example.com";
    let victim_tokens = get_erasure_tokens(&project_id.to_string(), victim, TEST_SECRET);
    let victim_token = victim_tokens
        .first()
        .cloned()
        .ok_or("expected scrub token")?;

    // ---- PART A: SecurityUserErasureRequest ----
    // Seed ClickHouse SecurityUserVaultV1 + SecurityEventItemV1 + PG SecurityEntityRisk
    ch.insert_json_each_row_bytes(
        "SecurityUserVaultV1",
        format!(
            "{}\n",
            json!({
                "projectId": project_id.to_string(),
                "token": victim_token,
                "userValue": victim,
                "firstSeenAt": format_clickhouse_datetime(now),
                "lastSeenAt": format_clickhouse_datetime(now),
            })
        )
        .as_bytes(),
    )
    .await?;

    let mut sec_ev = serde_json::Map::new();
    sec_ev.insert("_id".to_string(), json!(Uuid::new_v4().to_string()));
    sec_ev.insert("projectId".to_string(), json!(project_id.to_string()));
    sec_ev.insert("primaryEntityId".to_string(), json!("svc-1"));
    sec_ev.insert("primaryEntityType".to_string(), json!("Service"));
    sec_ev.insert("time".to_string(), json!(format_clickhouse_datetime64(now)));
    sec_ev.insert("eventUid".to_string(), json!("ev-gdpr-1"));
    sec_ev.insert("categoryUid".to_string(), json!(3));
    sec_ev.insert("categoryName".to_string(), json!("IAM"));
    sec_ev.insert("classUid".to_string(), json!(3002));
    sec_ev.insert("className".to_string(), json!("Authentication"));
    sec_ev.insert("activityName".to_string(), json!("Logon"));
    sec_ev.insert("severityId".to_string(), json!(2));
    sec_ev.insert("severityName".to_string(), json!("Low"));
    sec_ev.insert("statusName".to_string(), json!("Success"));
    sec_ev.insert("message".to_string(), json!("Sign in"));
    sec_ev.insert("vendorName".to_string(), json!("Okta"));
    sec_ev.insert("productName".to_string(), json!("SSO"));
    sec_ev.insert("ruleId".to_string(), json!(""));
    sec_ev.insert("ruleName".to_string(), json!(""));
    sec_ev.insert("mitreTactics".to_string(), json!([]));
    sec_ev.insert("mitreTechniques".to_string(), json!([]));
    sec_ev.insert("principalUser".to_string(), json!(victim));
    sec_ev.insert("principalHost".to_string(), json!("host-1"));
    sec_ev.insert("principalIp".to_string(), json!("198.51.100.10"));
    sec_ev.insert("principalProcess".to_string(), json!(""));
    sec_ev.insert("processName".to_string(), json!(""));
    sec_ev.insert("processPath".to_string(), json!(""));
    sec_ev.insert("processCommandLine".to_string(), json!(""));
    sec_ev.insert("parentProcessName".to_string(), json!(""));
    sec_ev.insert("parentProcessPath".to_string(), json!(""));
    sec_ev.insert("parentProcessCommandLine".to_string(), json!(""));
    sec_ev.insert("targetUser".to_string(), json!(""));
    sec_ev.insert("targetHost".to_string(), json!(""));
    sec_ev.insert("targetIp".to_string(), json!(""));
    sec_ev.insert("targetPort".to_string(), json!(0));
    sec_ev.insert("targetResource".to_string(), json!(""));
    sec_ev.insert("observables".to_string(), json!([victim, "198.51.100.10"]));
    sec_ev.insert("traceId".to_string(), json!(""));
    sec_ev.insert("spanId".to_string(), json!(""));
    sec_ev.insert("sessionId".to_string(), json!(""));
    sec_ev.insert("requestOutcome".to_string(), json!(""));
    sec_ev.insert(
        "attributes".to_string(),
        json!({
            "oneuptime.principal_user_hashed_as": victim_token,
        }),
    );
    sec_ev.insert(
        "retentionDate".to_string(),
        json!(format_clickhouse_datetime(now + Duration::days(90))),
    );
    sec_ev.insert(
        "createdAt".to_string(),
        json!(format_clickhouse_datetime(now)),
    );

    ch.insert_json_each_row_bytes(
        "SecurityEventItemV1",
        format!("{}\n", serde_json::Value::Object(sec_ev)).as_bytes(),
    )
    .await?;

    sqlx::query(
        r#"INSERT INTO "SecurityEntityRisk" (
               "_id", "version", "projectId", "entityType", "entityValue", "entityKey",
               "riskScore", "contributorCount", "contributions",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'User', $3, $3, 50, 1, '[]', 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(victim)
    .execute(&pool)
    .await?;

    let req_id = Uuid::new_v4();
    let enc_user = encrypt(victim, TEST_SECRET);
    sqlx::query(
        r#"INSERT INTO "SecurityUserErasureRequest" (
               "_id", "version", "projectId", "userToErase", "tokens", "status", "requestedAt",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, $4, 'InProgress', NOW(), 'System', NOW(), NOW())"#,
    )
    .bind(req_id)
    .bind(project_id)
    .bind(&enc_user)
    .bind(json!(victim_tokens))
    .execute(&pool)
    .await?;

    // Without ClickHouse -> MUST NOT mark Completed!
    let failed_summary = process_security_user_erasure_requests(&deps_no_ch).await?;
    assert_eq!(failed_summary.requests_completed, 0);
    assert_eq!(failed_summary.requests_failed, 1);

    // With ClickHouse -> puts Hash token back, deletes Vault, unnames PG records, and completes!
    let test_opts = SecurityUserErasureOptions {
        suppression_settle_ms: 0,
        detection_turn_settle_ms: 0,
        retry_backoff_ms: 0,
        sync_mutations: true,
        ..SecurityUserErasureOptions::default()
    };
    let mut completed = 0u64;
    for _ in 0..6 {
        let tick = process_open_requests_with_options(&deps, &test_opts).await?;
        completed += tick.requests_completed;
        if completed > 0 {
            break;
        }
    }
    assert_eq!(completed, 1);

    let req_row = sqlx::query(
        r#"SELECT "status", "userToErase", "vaultEntriesDeleted", "eventsUnnamed"
           FROM "SecurityUserErasureRequest" WHERE "_id" = $1"#,
    )
    .bind(req_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(req_row.try_get::<String, _>("status")?, "Completed");
    assert!(req_row
        .try_get::<Option<String>, _>("userToErase")?
        .is_none());
    assert_eq!(req_row.try_get::<i32, _>("vaultEntriesDeleted")?, 1);
    assert_eq!(req_row.try_get::<i32, _>("eventsUnnamed")?, 1);

    // Verify ClickHouse restored the vault token and marked the event erased.
    let ev_stmt = Statement::from_sql(format!(
        "SELECT principalUser, observables, attributes FROM {}.SecurityEventItemV1 WHERE projectId = '{}' AND eventUid = 'ev-gdpr-1'",
        ch.database(),
        project_id
    ));
    let ev_rows = ch
        .query_statement_json_values(&ev_stmt, &QuerySettings::background())
        .await?;
    assert_eq!(ev_rows.len(), 1);
    assert_eq!(
        ev_rows[0].get("principalUser").and_then(Value::as_str),
        Some(victim_token.as_str())
    );
    assert_eq!(
        ev_rows[0]
            .get("attributes")
            .and_then(|a| a.get("oneuptime.principal_user_erased"))
            .and_then(Value::as_str),
        Some("erasure-request")
    );

    // Verify SecurityUserVaultV1 has zero remaining rows for this token.
    let vault_stmt = Statement::from_sql(format!(
        "SELECT token FROM {}.SecurityUserVaultV1 WHERE projectId = '{}' AND token = '{}'",
        ch.database(),
        project_id,
        victim_token
    ));
    let vault_rows = ch
        .query_statement_json_values(&vault_stmt, &QuerySettings::background())
        .await?;
    assert!(vault_rows.is_empty());

    // Verify re-queue helpers work cleanly
    let _ = requeue_falsely_completed_user_erasure_requests(&pool).await?;
    Ok(())
}

/// A request SLO's filter is kept as Node's service kept it - trimmed - and one the counting
/// cannot read is refused when the SLO is saved, with what to write instead, rather than
/// counted as every request (`validateRequestFilter`).
#[tokio::test]
async fn an_slo_keeps_its_request_filter_trimmed_and_refuses_one_it_cannot_read() -> TestResult {
    let Some((_pg_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project_id = seed_project(&pool).await?;
    let deps = build_deps(pool.clone(), None)?;
    let table = ou_db_pg::find_table("ServiceLevelObjective").ok_or("the SLO table")?;
    let slo = |filter: &str| {
        json!({
            "projectId": project_id.to_string(),
            "name": "Checkout requests",
            "sliType": "Request Success",
            "targetPercentage": 99,
            "requestFilter": filter,
        })
        .as_object()
        .cloned()
        .unwrap_or_default()
    };
    let root = ou_db_pg::InteractionProps::root();
    let refused = deps
        .service
        .create(
            table,
            slo("@http.route:/checkout* status:error"),
            &root,
            Vec::new(),
        )
        .await;
    assert!(
        matches!(
            &refused,
            Err(ou_db_pg::DbError::BadData(message))
                if message == "The request filter takes span attributes and the span's name, such as @http.route:/checkout* or name:\"POST /checkout\". \"status:error\" is neither."
        ),
        "{refused:?}"
    );
    let created = deps
        .service
        .create(table, slo("  name:\"POST /checkout\"  "), &root, Vec::new())
        .await?;
    let id = created
        .record
        .get("_id")
        .and_then(serde_json::Value::as_str)
        .ok_or("the SLO's id")?;
    let stored: Option<String> = sqlx::query_scalar(
        r#"SELECT "requestFilter" FROM "ServiceLevelObjective" WHERE "_id" = $1::uuid"#,
    )
    .bind(id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(stored.as_deref(), Some("name:\"POST /checkout\""));
    Ok(())
}
