//! Live PostgreSQL & ClickHouse integration tests for Data Observability staging table
//! comparison, Database Agent work/result flows, check planning, store scanner jobs, and
//! table usage job executors.

use crate::support::{database, project, RecordingWriter, TestResult};
use async_trait::async_trait;
use chrono::Utc;
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_config::EnvSource;
use ou_crypto::encrypt;
use ou_database_agent::work::{DatabaseAgentDataObservabilityPosture, DatabaseAgentEngine};
use ou_db_ch::schema::{ClickHouseBaseline, ClusterTarget};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_db_pg::trial_features::{NothingHeldBack, TrialFeatureGate};
use ou_db_pg::{DbError, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::data_observability::asset_facts::{
    ColumnChange, ColumnChangeKind, DataAssetColumn,
};
use ou_domain_platform::data_observability::check_ingest::IngestStore;
use ou_domain_platform::data_observability::check_planner::{
    plan_due_checks, plan_due_checks_for_agent,
};
use ou_domain_platform::data_observability::circuit_breaker::{
    switched_off_answer, CircuitBreaker, CircuitBreakerRequest,
};
use ou_domain_platform::data_observability::collection::{
    claim_and_queue_due_stores, ApprovedHosts, CollectionContext, DatabaseHostGuard,
};
use ou_domain_platform::data_observability::database_agents::{
    accept_result, claim_due_stores_for_agent, hand_out_work, read_database_agent,
    AgentCollectContext, AuthenticatedDatabaseAgent, AGENT_TOO_OLD_FOR_SERVER_WIDE,
    DATABASE_SERVER_RESOURCE_TYPE, NAME_THE_DATABASE, NOT_A_SNAPSHOT, NO_DATABASE_NAMED,
    STORE_NOT_FOUND,
};
use ou_domain_platform::data_observability::metric_rows::{
    MetricDefinition, MetricRowsWriter, MetricWriteError,
};
use ou_domain_platform::data_observability::read_scope::ReadScope;
use ou_domain_platform::data_observability::spend_ingest::{CollectedJobSpend, WrittenTableRef};
use ou_domain_platform::data_observability::staging_comparison::{
    compare_columns, describe_column_difference, StagingTableComparison,
};
use ou_domain_platform::data_observability::store_scanner::{
    collect_store_with_deps, count_watched_tables, register_watched_table_jobs,
    server_database_host_guard, DataStoreScannerExecutor, WatchedTableCostReport,
};
use ou_domain_platform::data_observability::table_health::{
    collect_table_health, CollectedLineageEdge, CollectedTable, TableHealthCollectOptions,
    TableHealthSnapshot, TableHealthTarget,
};
use ou_domain_platform::data_observability::table_health_ingest::{
    record_snapshot, IngestContext, NoWatchedTableLimit,
};
use ou_domain_platform::data_observability::table_usage::TableUsageDiscovery;
use ou_domain_platform::data_observability::table_usage_jobs::{
    discover_project_spans, TableUsageExecutor, DISCOVER_FOR_PROJECTS_JOB, DISCOVER_JOB,
};
use ou_domain_platform::data_observability::trace_job_discovery::TraceJobDiscovery;
use ou_domain_platform::data_observability::watched_tables::WatchedTableBilling;
use ou_domain_platform::production_review::data_impact::WatchedTable;
use ou_domain_platform::state::{CallerPrincipal, CredentialKind};
use ou_jobs::PgJobQueue;
use ou_testkit::TestClickHouseDatabase;
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry, DomainJobExecutor};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::queues::QueueName;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use uuid::Uuid;

const SECRET: &str = "data-observability-staging-secret-0123456789";

#[derive(Debug)]
struct LocalGuard;

#[async_trait]
impl DatabaseHostGuard for LocalGuard {
    async fn refusal(&self, _host: &str) -> Option<String> {
        None
    }

    async fn approved_addresses(&self, _host: &str) -> Result<Vec<std::net::IpAddr>, String> {
        Ok(vec![std::net::IpAddr::from([127, 0, 0, 1])])
    }
}

#[derive(Debug)]
struct RefusingTrialGate;

#[async_trait]
impl TrialFeatureGate for RefusingTrialGate {
    fn holds_back(&self) -> bool {
        true
    }

    async fn may_use(&self, _project_id: &str) -> Result<bool, DbError> {
        Ok(false)
    }
}

#[derive(Debug)]
struct FakeCostReport {
    fail: AtomicBool,
    calls: AtomicUsize,
}

#[async_trait]
impl WatchedTableCostReport for FakeCostReport {
    async fn report(&self, _project_id: Uuid, _count: i64, _reported: i64) -> Result<(), String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.fail.load(Ordering::SeqCst) {
            Err("provider offline".to_string())
        } else {
            Ok(())
        }
    }
}

fn pg_service(pool: &PgPool) -> Arc<PgService> {
    Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            hooks: PgHookRegistry::new(),
            ..PgServiceConfig::default()
        },
    ))
}

#[test]
fn staging_column_difference_descriptions_cover_every_change_kind() {
    let make = |kind: ColumnChangeKind, column: &str, position: u64| ColumnChange {
        kind,
        column: column.to_string(),
        position,
        previous_name: None,
        previous_data_type: None,
        data_type: None,
        previous_is_nullable: None,
        is_nullable: None,
    };
    let mut added = make(ColumnChangeKind::Added, "notes", 1);
    added.data_type = Some("text".to_string());
    assert_eq!(
        describe_column_difference(&added),
        "notes is only on staging"
    );
    let mut removed = make(ColumnChangeKind::Removed, "legacy", 2);
    removed.previous_data_type = Some("text".to_string());
    assert_eq!(
        describe_column_difference(&removed),
        "legacy is only in production"
    );
    let mut renamed = make(ColumnChangeKind::Renamed, "customer_id", 3);
    renamed.previous_name = Some("cust_id".to_string());
    assert_eq!(
        describe_column_difference(&renamed),
        "cust_id is customer_id on staging"
    );
    let mut retyped = make(ColumnChangeKind::TypeChanged, "total", 4);
    retyped.data_type = Some("numeric".to_string());
    retyped.previous_data_type = Some("integer".to_string());
    assert_eq!(
        describe_column_difference(&retyped),
        "total is numeric on staging, integer in production"
    );
    let nullable = make(ColumnChangeKind::NullabilityChanged, "email", 5);
    assert_eq!(
        describe_column_difference(&nullable),
        "email allows empty values differently on staging"
    );
    let diffs = compare_columns(
        Some(&json!([
            {"name": "id", "dataType": "integer", "isNullable": false, "position": 1},
            {"name": "old_col", "dataType": "text", "isNullable": true, "position": 2}
        ])),
        Some(&json!([
            {"name": "id", "dataType": "bigint", "isNullable": false, "position": 1},
            {"name": "new_col", "dataType": "text", "isNullable": true, "position": 3}
        ])),
    );
    assert!(diffs.iter().any(|d| d.contains("id is bigint on staging")));
    assert!(diffs.iter().any(|d| d.contains("only in production")));
    assert!(diffs.iter().any(|d| d.contains("only on staging")));
}

#[tokio::test]
async fn staging_table_comparison_runs_live_checks_and_handles_probe_only_and_missing_copies(
) -> TestResult {
    let Some((db, pool)) = database().await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    project(&pool, project_id).await?;

    // Create a real staging table inside this test PG database to query against.
    sqlx::query(
        r#"CREATE TABLE IF NOT EXISTS public.staging_orders (
             id integer PRIMARY KEY,
             status text,
             customer_id integer
           )"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(r#"CREATE TABLE IF NOT EXISTS public.staging_customers (id integer PRIMARY KEY)"#)
        .execute(&pool)
        .await?;
    sqlx::query(r#"INSERT INTO public.staging_customers (id) VALUES (10)"#)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO public.staging_orders (id, status, customer_id)
           VALUES (1, 'paid', 10), (2, 'bad', 99)"#,
    )
    .execute(&pool)
    .await?;

    let comp = StagingTableComparison::new(pool.clone(), Arc::new(LocalGuard), SECRET, None);
    assert!(format!("{comp:?}").contains("StagingTableComparison"));

    // Empty asset_key -> None.
    assert!(comp
        .compare(project_id, &WatchedTable::default())
        .await
        .is_none());

    let prod_store = Uuid::new_v4();
    let prod_asset = Uuid::new_v4();
    let watched = WatchedTable {
        id: prod_asset,
        name: "staging_orders".to_string(),
        schema_name: "public".to_string(),
        asset_key: "public.staging_orders".to_string(),
        data_store_name: "prod".to_string(),
    };
    // No staging stores yet -> None.
    assert!(comp.compare(project_id, &watched).await.is_none());

    let staging_store = Uuid::new_v4();
    let staging_asset = Uuid::new_v4();
    let probe_id = Uuid::new_v4();
    let enc_conn = encrypt(db.url(), SECRET);

    sqlx::query(
        r#"INSERT INTO "DataStore" (_id, version, "projectId", name, "storeKey", kind, environment, "connectionString")
           VALUES ($1, 1, $2, 'prod', $3, 'PostgreSQL', 'Production', NULL),
                  ($4, 1, $2, 'staging-pg', $5, 'PostgreSQL', 'Staging', $6)"#,
    )
    .bind(prod_store)
    .bind(project_id)
    .bind(format!("prod:{prod_store}"))
    .bind(staging_store)
    .bind(format!("stg:{staging_store}"))
    .bind(&enc_conn)
    .execute(&pool)
    .await?;

    // Staging store exists, but copy asset not yet inserted -> None.
    assert!(comp.compare(project_id, &watched).await.is_none());

    sqlx::query(
        r#"INSERT INTO "DataAsset" (_id, version, "projectId", "dataStoreId", "assetKey", "schemaName", name, "rowCount", columns)
           VALUES ($1, 1, $2, $3, 'public.staging_orders', 'public', 'staging_orders', 100,
                   '[{"name":"id","dataType":"integer","isNullable":false,"position":1},{"name":"status","dataType":"text","isNullable":true,"position":2}]'::jsonb),
                  ($4, 1, $2, $5, 'public.staging_orders', 'public', 'staging_orders', 2,
                   '[{"name":"id","dataType":"integer","isNullable":false,"position":1},{"name":"status","dataType":"text","isNullable":true,"position":2},{"name":"customer_id","dataType":"integer","isNullable":true,"position":3}]'::jsonb)"#,
    )
    .bind(prod_asset)
    .bind(project_id)
    .bind(prod_store)
    .bind(staging_asset)
    .bind(staging_store)
    .execute(&pool)
    .await?;

    // Staging store with NO checks -> returns row/column comparison with empty checks.
    let no_checks = comp
        .compare(project_id, &watched)
        .await
        .ok_or("expected staging comparison")?;
    assert_eq!(no_checks.store_name, "staging-pg");
    assert_eq!(no_checks.production_rows, Some(100.0));
    assert_eq!(no_checks.staging_rows, Some(2.0));
    assert!(no_checks.are_checks_run);
    assert!(no_checks.checks.is_empty());
    assert_eq!(
        no_checks.column_differences,
        vec!["customer_id is only on staging"]
    );

    // Insert enabled checks (Row Count, Invalid Percent, Orphan Count, Custom SQL, and a broken check).
    let chk_rows = Uuid::new_v4();
    let chk_inv = Uuid::new_v4();
    let chk_orphan = Uuid::new_v4();
    let chk_custom = Uuid::new_v4();
    let chk_bad = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataCheck" (_id, version, "projectId", "dataStoreId", "dataAssetId", name,
                                    "checkType", "columnName", "acceptedValues", "referenceTableKey",
                                    "referenceColumnName", "customSql", "lastValue", "isEnabled")
           VALUES ($1, 1, $6, $7, $8, 'Row count', 'Row Count', NULL, NULL, NULL, NULL, NULL, 100, true),
                  ($2, 1, $6, $7, $8, 'Bad status', 'Invalid Percent', 'status', '["paid"]'::jsonb, NULL, NULL, NULL, 0, true),
                  ($3, 1, $6, $7, $8, 'Orphans', 'Orphan Count', 'customer_id', NULL, 'public.staging_customers', 'id', NULL, 0, true),
                  ($4, 1, $6, $7, $8, 'Custom', 'Custom SQL', NULL, NULL, NULL, NULL, 'SELECT COUNT(*) AS value FROM public.staging_orders', 100, true),
                  ($5, 1, $6, $7, $8, 'Broken', 'Null Percent', NULL, NULL, NULL, NULL, NULL, 0, true)"#,
    )
    .bind(chk_rows)
    .bind(chk_inv)
    .bind(chk_orphan)
    .bind(chk_custom)
    .bind(chk_bad)
    .bind(project_id)
    .bind(prod_store)
    .bind(prod_asset)
    .execute(&pool)
    .await?;

    let with_checks = comp
        .compare(project_id, &watched)
        .await
        .ok_or("expected staging comparison with checks")?;
    assert!(with_checks.are_checks_run);
    assert_eq!(with_checks.checks.len(), 5);
    let by_name = |name: &str| with_checks.checks.iter().find(|c| c.name == name);
    assert_eq!(by_name("Row count").and_then(|c| c.staging), Some(2.0));
    assert_eq!(by_name("Row count").and_then(|c| c.production), Some(100.0));
    assert_eq!(by_name("Bad status").and_then(|c| c.staging), Some(50.0));
    assert_eq!(by_name("Orphans").and_then(|c| c.staging), Some(1.0));
    assert_eq!(by_name("Custom").and_then(|c| c.staging), Some(2.0));
    assert!(by_name("Broken").and_then(|c| c.error.as_ref()).is_some());

    // Probe-only staging store -> catalog compared, checks not run.
    sqlx::query(
        r#"INSERT INTO "Probe" (_id, version, "projectId", name, slug, key, "probeVersion")
           VALUES ($1, 1, $2, 'Probe', 'probe', 'pk', '1.0.0')"#,
    )
    .bind(probe_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(r#"UPDATE "DataStore" SET "scanProbeId" = $1 WHERE "_id" = $2"#)
        .bind(probe_id)
        .bind(staging_store)
        .execute(&pool)
        .await?;
    let probe_only = comp
        .compare(project_id, &watched)
        .await
        .ok_or("expected probe-only staging comparison")?;
    assert!(!probe_only.are_checks_run);
    assert!(probe_only.checks.is_empty());

    // Unsupported store kind returns empty checks cleanly.
    sqlx::query(
        r#"UPDATE "DataStore" SET "scanProbeId" = NULL, kind = 'AWS S3 Bucket' WHERE "_id" = $1"#,
    )
    .bind(staging_store)
    .execute(&pool)
    .await?;
    let unsupported = comp
        .compare(project_id, &watched)
        .await
        .ok_or("expected unsupported staging comparison")?;
    assert!(unsupported.checks.is_empty());

    Ok(())
}

#[tokio::test]
async fn database_agents_hand_out_work_and_accept_results_end_to_end() -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    let server_pg = Uuid::new_v4();
    let server_mysql = Uuid::new_v4();
    let agent_pg_id = Uuid::new_v4();
    let agent_mysql_old_id = Uuid::new_v4();
    project(&pool, project_id).await?;

    sqlx::query(
        r#"INSERT INTO "DatabaseServer" (_id, version, "projectId", name, slug, "databaseIdentifier", "dbSystem")
           VALUES ($1, 1, $3, 'pg-1', 'pg-1', 'pg-1', 'postgresql'),
                  ($2, 1, $3, 'my-1', 'my-1', 'my-1', 'mysql')"#,
    )
    .bind(server_pg)
    .bind(server_mysql)
    .bind(project_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "ResourceAiAgent" (_id, version, "projectId", "resourceType", "resourceId", "agentVersion", "connectionStatus", "lastAliveAt", posture)
           VALUES ($1, 1, $3, 'DatabaseServer', $4, '18.8.0', 'connected', now(),
                   '{"dataObservability":{"isOn":true,"workVersion":2,"engine":"postgresql","runsChecks":true,"runsCustomSql":true}}'::jsonb),
                  ($2, 1, $3, 'DatabaseServer', $5, '18.7.0', 'connected', now(),
                   '{"dataObservability":{"isOn":true,"workVersion":1,"engine":"mysql","runsChecks":true,"runsCustomSql":false}}'::jsonb)"#,
    )
    .bind(agent_pg_id)
    .bind(agent_mysql_old_id)
    .bind(project_id)
    .bind(server_pg)
    .bind(server_mysql)
    .execute(&pool)
    .await?;

    let agent_pg = read_database_agent(&pool, agent_pg_id, project_id)
        .await?
        .ok_or("pg agent should exist")?;
    assert_eq!(agent_pg.resource_id, Some(server_pg));
    assert!(read_database_agent(&pool, Uuid::new_v4(), project_id)
        .await?
        .is_none());

    let agent_mysql_old = read_database_agent(&pool, agent_mysql_old_id, project_id)
        .await?
        .ok_or("mysql agent should exist")?;

    // Limit <= 0 returns empty immediately.
    assert!(
        claim_due_stores_for_agent(&pool, server_pg, project_id, 0, Utc::now())
            .await?
            .is_empty()
    );

    let service = pg_service(&pool);
    let writer = RecordingWriter::default();
    let ctx = AgentCollectContext {
        pool: &pool,
        service: &service,
        cache: &LocalCacheBackend::new(16),
        writer: &writer,
        watched_tables: &NoWatchedTableLimit,
    };

    // Disabled agent and agent with no resource_id get empty work.
    let disabled_agent = AuthenticatedDatabaseAgent {
        id: Uuid::new_v4(),
        project_id,
        resource_id: None,
        resource_type: DATABASE_SERVER_RESOURCE_TYPE.to_string(),
        posture: Some(DatabaseAgentDataObservabilityPosture {
            is_on: true,
            setting: None,
            off_reason: None,
            engine: Some(DatabaseAgentEngine::Postgresql),
            runs_checks: true,
            runs_custom_sql: false,
            work_version: 2,
        }),
    };
    assert!(hand_out_work(&ctx, &disabled_agent).await?.is_empty());
    assert!(hand_out_work(&ctx, &agent_pg).await?.is_empty());

    // Insert 3 PG-server stores:
    //  1) valid PostgreSQL store with due valid + refused check + freshness asset
    //  2) mismatched MySQL store assigned to PG server -> records failure
    //  3) invalid database name -> records NAME_THE_DATABASE failure
    let store_ok = Uuid::new_v4();
    let store_mismatch = Uuid::new_v4();
    let store_bad_db = Uuid::new_v4();
    let store_mysql_server_wide = Uuid::new_v4();
    let asset_ok = Uuid::new_v4();
    let asset_dropped = Uuid::new_v4();
    let check_ok = Uuid::new_v4();
    let check_refused_dropped = Uuid::new_v4();
    let check_refused_bad = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "DataStore" (_id, version, "projectId", name, "storeKey", kind,
                                    "isTableHealthEnabled", "tableHealthDatabaseServerId",
                                    "tableHealthDatabaseName", "scanExclusions")
           VALUES ($1, 1, $5, 'Shop PG', 'k1', 'PostgreSQL', true, $6, 'shop', '["tmp.*"]'::jsonb),
                  ($2, 1, $5, 'Wrong Engine', 'k2', 'MySQL', true, $6, 'shop', NULL),
                  ($3, 1, $5, 'Bad DB Name', 'k3', 'PostgreSQL', true, $6, 'bad/db', NULL),
                  ($4, 1, $5, 'Server Wide MySQL', 'k4', 'MySQL', true, $7, '', NULL)"#,
    )
    .bind(store_ok)
    .bind(store_mismatch)
    .bind(store_bad_db)
    .bind(store_mysql_server_wide)
    .bind(project_id)
    .bind(server_pg)
    .bind(server_mysql)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "DataAsset" (_id, version, "projectId", "dataStoreId", "assetKey",
                                    "schemaName", name, "isDropped", "freshnessColumn")
           VALUES ($1, 1, $3, $4, 'public.orders', 'public', 'orders', false, 'updated_at'),
                  ($2, 1, $3, $4, 'public.gone', 'public', 'gone', true, NULL)"#,
    )
    .bind(asset_ok)
    .bind(asset_dropped)
    .bind(project_id)
    .bind(store_ok)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "DataCheck" (_id, version, "projectId", "dataStoreId", "dataAssetId", name,
                                    "checkType", "columnName", "referenceTableKey", "referenceColumnName",
                                    "customSql", "samplePercent", "isEnabled")
           VALUES ($1, 1, $4, $5, $6, 'Orders rows', 'Row Count', NULL, NULL, NULL, NULL, 10, true),
                  ($2, 1, $4, $5, $7, 'Gone check', 'Row Count', NULL, NULL, NULL, NULL, NULL, true),
                  ($3, 1, $4, $5, $6, 'Bad check', 'Null Percent', NULL, NULL, NULL, NULL, NULL, true)"#,
    )
    .bind(check_ok)
    .bind(check_refused_dropped)
    .bind(check_refused_bad)
    .bind(project_id)
    .bind(store_ok)
    .bind(asset_ok)
    .bind(asset_dropped)
    .execute(&pool)
    .await?;

    let work = hand_out_work(&ctx, &agent_pg).await?;
    assert_eq!(work.len(), 1);
    assert_eq!(work[0].data_store_id, store_ok.to_string());
    assert_eq!(work[0].database_name.as_deref(), Some("shop"));
    assert_eq!(work[0].exclusions, vec!["tmp.*"]);
    assert_eq!(work[0].checks.len(), 1);
    assert_eq!(work[0].freshness_reads.len(), 1);
    assert!(work[0].reads_view_lineage);

    // Mismatched engine & bad DB name recorded failures on their stores.
    let bad_db_msg: Option<String> =
        sqlx::query_scalar(r#"SELECT "tableHealthMessage" FROM "DataStore" WHERE "_id" = $1"#)
            .bind(store_bad_db)
            .fetch_one(&pool)
            .await?;
    assert_eq!(bad_db_msg.as_deref(), Some(NAME_THE_DATABASE));

    // Old MySQL agent rejects server-wide MySQL store.
    assert!(hand_out_work(&ctx, &agent_mysql_old).await?.is_empty());
    let old_msg: Option<String> =
        sqlx::query_scalar(r#"SELECT "tableHealthMessage" FROM "DataStore" WHERE "_id" = $1"#)
            .bind(store_mysql_server_wide)
            .fetch_one(&pool)
            .await?;
    assert_eq!(old_msg.as_deref(), Some(AGENT_TOO_OLD_FOR_SERVER_WIDE));

    // Also test plan_due_checks (with keep_failing_rows + BigQuery scan limits & freshness gating).
    sqlx::query(
        r#"INSERT INTO "DataObservabilitySetting" (_id, version, "projectId", "keepFailingRows",
                                                    "maxGigabytesScannedPerCheck", "waitWhenDatabaseIsBusy")
           VALUES ($1, 1, $2, true, 5, true)
           ON CONFLICT ("projectId") DO UPDATE SET
             "keepFailingRows" = EXCLUDED."keepFailingRows",
             "maxGigabytesScannedPerCheck" = EXCLUDED."maxGigabytesScannedPerCheck",
             "waitWhenDatabaseIsBusy" = EXCLUDED."waitWhenDatabaseIsBusy""#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;
    let pii_col = Uuid::new_v4();
    sqlx::query(
        r#"UPDATE "DataAsset" SET columns = '[{"name":"email","dataType":"text","isNullable":true,"position":1}]'::jsonb
           WHERE "_id" = $1"#,
    )
    .bind(asset_ok)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataStoreFinding" (_id, version, "projectId", "dataStoreId", "findingKey",
                                           location, "dataTypeId", "dataTypeName", sensitivity, "isConfirmed")
           VALUES ($1, 1, $2, $3, 'public.orders.email:email-address', 'public.orders.email', 'email-address', 'Email Address', 'Medium', true)"#,
    )
    .bind(pii_col)
    .bind(project_id)
    .bind(store_ok)
    .execute(&pool)
    .await?;
    let inv_check = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataCheck" (_id, version, "projectId", "dataStoreId", "dataAssetId", name,
                                    "checkType", "columnName", "acceptedValues", "isEnabled")
           VALUES ($1, 1, $2, $3, $4, 'Invalid email', 'Invalid Percent', 'email', '["a@b.com"]'::jsonb, true)"#,
    )
    .bind(inv_check)
    .bind(project_id)
    .bind(store_ok)
    .bind(asset_ok)
    .execute(&pool)
    .await?;

    let now_mid_hour = Utc::now()
        .date_naive()
        .and_hms_opt(12, 30, 0)
        .map(|dt| dt.and_utc())
        .unwrap_or_else(Utc::now);
    let bq_plan = plan_due_checks(
        &pool,
        &service,
        ctx.cache,
        store_ok,
        "bigquery",
        now_mid_hour,
    )
    .await?;
    assert!(bq_plan.wait_when_busy);
    assert!(bq_plan
        .planned
        .iter()
        .any(|c| c.max_bytes_scanned == Some(5 * 1024 * 1024 * 1024)));
    assert!(bq_plan.planned.iter().any(|c| {
        c.sample
            .as_ref()
            .is_some_and(|s| s.masked_columns.contains_key("email"))
    }));
    // The project's limit holds for a table's freshness column too.
    assert_eq!(
        bq_plan.freshness_max_bytes_scanned,
        Some(5 * 1024 * 1024 * 1024)
    );
    // BigQuery outside first 5 min of hour skips freshness SQL.
    assert_eq!(bq_plan.freshness_reads[0].sql, None);
    // Reset nextRunAt or query agent plan for dropped/refused checks too.
    let agent_plan = plan_due_checks_for_agent(
        &pool,
        &service,
        ctx.cache,
        store_ok,
        "postgresql",
        Utc::now(),
    )
    .await?;
    assert!(!agent_plan.checks.is_empty());

    // accept_result edge cases & happy path.
    assert_eq!(
        accept_result(&ctx, &agent_pg, &json!({ "dataStoreId": "not-uuid" })).await?,
        Err(NO_DATABASE_NAMED.to_string())
    );
    assert_eq!(
        accept_result(
            &ctx,
            &disabled_agent,
            &json!({ "dataStoreId": store_ok.to_string() })
        )
        .await?,
        Err(STORE_NOT_FOUND.to_string())
    );
    assert_eq!(
        accept_result(
            &ctx,
            &agent_pg,
            &json!({ "dataStoreId": Uuid::new_v4().to_string() })
        )
        .await?,
        Err(STORE_NOT_FOUND.to_string())
    );
    // Error report records failure and returns accepted: true.
    assert_eq!(
        accept_result(
            &ctx,
            &agent_pg,
            &json!({ "dataStoreId": store_ok.to_string(), "error": "connection refused" })
        )
        .await?,
        Ok(json!({ "accepted": true }))
    );
    // Wrong engine snapshot refused.
    assert_eq!(
        accept_result(
            &ctx,
            &agent_pg,
            &json!({
                "dataStoreId": store_ok.to_string(),
                "snapshot": { "engine": "mysql", "tables": [] }
            })
        )
        .await?,
        Err(NOT_A_SNAPSHOT.to_string())
    );
    // Valid snapshot accepted and ingests tables + check results!
    let accepted = accept_result(
        &ctx,
        &agent_pg,
        &json!({
            "dataStoreId": store_ok.to_string(),
            "snapshot": {
                "engine": "postgresql",
                "isComplete": true,
                "tables": [
                    {
                        "schema": "public",
                        "name": "orders",
                        "kind": "Table",
                        "estimatedRows": 42,
                        "columns": [{"name": "id", "dataType": "integer", "isNullable": false, "position": 1}]
                    }
                ],
                "checkResults": [
                    { "checkId": check_ok.to_string(), "values": [{ "segment": null, "value": 42 }] }
                ]
            }
        }),
    )
    .await?;
    assert_eq!(
        accepted,
        Ok(json!({ "accepted": true, "tables": 1, "schemaChanges": 2 }))
    );

    Ok(())
}

#[tokio::test]
async fn store_scanner_and_table_usage_executors_cover_all_job_paths() -> TestResult {
    let Some((db, pool)) = database().await? else {
        return Ok(());
    };
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let project_id = Uuid::new_v4();
    let store_id = Uuid::new_v4();
    let asset_id = Uuid::new_v4();
    project(&pool, project_id).await?;

    let enc_conn = encrypt(db.url(), SECRET);
    sqlx::query(
        r#"INSERT INTO "DataStore" (_id, version, "projectId", name, "storeKey", kind,
                                    "connectionString", "isTableHealthEnabled", "tableHealthTarget")
           VALUES ($1, 1, $2, 'Main PG', $3, 'PostgreSQL', $4, true, '{}'::jsonb)"#,
    )
    .bind(store_id)
    .bind(project_id)
    .bind(format!("scan:{store_id}"))
    .bind(&enc_conn)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataAsset" (_id, version, "projectId", "dataStoreId", "assetKey",
                                    "schemaName", name, "assetKind", "isDropped")
           VALUES ($1, 1, $2, $3, 'public.items', 'public', 'items', 'Table', false)"#,
    )
    .bind(asset_id)
    .bind(project_id)
    .bind(store_id)
    .execute(&pool)
    .await?;

    let service = pg_service(&pool);
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(128));

    // Guard check from env switch & billing flag.
    let deps_no_ch = ExecutorDeps::new(pool.clone(), Arc::clone(&service), Arc::clone(&cache))
        .with_env(Arc::new(EnvSource::from_pairs([(
            "DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES",
            "true",
        )])));
    assert!(server_database_host_guard(&deps_no_ch).block_private_addresses);

    // count_watched_tables: billing off -> 0; billing on + has_price + no reporter -> not_reported;
    // failing reporter -> logged error; succeeding reporter -> written; re-run -> unchanged; deadline passed -> break.
    let off = count_watched_tables(&pool, &WatchedTableBilling::default(), None, &|| false).await?;
    assert_eq!(off.projects, 0);

    let billed = WatchedTableBilling {
        billing_enabled: true,
        has_price: true,
        ..WatchedTableBilling::default()
    };
    let no_rep = count_watched_tables(&pool, &billed, None, &|| false).await?;
    assert_eq!(no_rep.not_reported, 1);

    let reporter = Arc::new(FakeCostReport {
        fail: AtomicBool::new(true),
        calls: AtomicUsize::new(0),
    });
    let failed_rep =
        count_watched_tables(&pool, &billed, Some(reporter.as_ref()), &|| false).await?;
    assert_eq!(failed_rep.written, 0);
    assert_eq!(reporter.calls.load(Ordering::SeqCst), 1);

    reporter.fail.store(false, Ordering::SeqCst);
    let ok_rep = count_watched_tables(&pool, &billed, Some(reporter.as_ref()), &|| false).await?;
    assert_eq!(ok_rep.written, 1);

    let unchanged_rep =
        count_watched_tables(&pool, &billed, Some(reporter.as_ref()), &|| false).await?;
    assert_eq!(unchanged_rep.written, 0);

    let timed_out = count_watched_tables(&pool, &billed, None, &|| true).await?;
    assert_eq!(timed_out.projects, 0);

    // collect_store_with_deps: refused by trial gate -> Ok(None); missing ClickHouse -> Err.
    let mut deps_trial_refused =
        ExecutorDeps::new(pool.clone(), Arc::clone(&service), Arc::clone(&cache));
    deps_trial_refused.trial_gate = Arc::new(RefusingTrialGate);
    assert!(collect_store_with_deps(
        &deps_trial_refused,
        None,
        &NoWatchedTableLimit,
        project_id,
        store_id
    )
    .await?
    .is_none());
    assert!(collect_store_with_deps(
        &deps_no_ch,
        None,
        &NoWatchedTableLimit,
        project_id,
        store_id
    )
    .await
    .is_err());

    // register_watched_table_jobs + DataStoreScannerExecutor dispatch paths.
    let mut registry =
        DomainExecutorRegistry::new(Arc::new(DataStoreScannerExecutor::new(deps_no_ch.clone())));
    register_watched_table_jobs(&mut registry, &deps_no_ch, billed.clone());

    let exec_billed =
        DataStoreScannerExecutor::with_watched_table_billing(deps_no_ch.clone(), billed.clone())
            .with_cost_report(reporter);
    let make_ctx = |name: &str, data: Value| {
        WorkerJobContext::new(
            name,
            QueueName::Worker,
            json!({ "jobName": name, "data": data }),
            JobDeadline::with_timeout(std::time::Duration::from_secs(30)),
        )
    };

    let spec_due = find_job_spec("DataObservability:CollectDueStores", false)
        .ok_or("missing CollectDueStores spec")?;
    let due_res = exec_billed
        .execute(spec_due, &make_ctx(spec_due.name, json!({})))
        .await?;
    assert!(due_res.summary.contains("due stores"));

    let spec_collect = find_job_spec("DataObservability:CollectStore", false)
        .ok_or("missing CollectStore spec")?;
    let no_ids = exec_billed
        .execute(spec_collect, &make_ctx(spec_collect.name, json!({})))
        .await?;
    assert!(no_ids.summary.contains("names no store"));

    let spec_count = find_job_spec("DataObservability:CountWatchedTables", false)
        .ok_or("missing CountWatchedTables spec")?;
    let count_res = exec_billed
        .execute(spec_count, &make_ctx(spec_count.name, json!({})))
        .await?;
    assert!(count_res.summary.contains("Counted the watched tables"));

    let exec_free = DataStoreScannerExecutor::new(deps_no_ch.clone());
    let free_res = exec_free
        .execute(spec_count, &make_ctx(spec_count.name, json!({})))
        .await?;
    assert!(free_res.summary.contains("Billing is off"));

    let spec_bi = find_job_spec("DataObservability:SyncBiDashboards", false)
        .ok_or("missing SyncBiDashboards spec")?;
    let bi_res = exec_free
        .execute(spec_bi, &make_ctx(spec_bi.name, json!({})))
        .await?;
    assert!(bi_res.summary.contains("Read 0 BI tools"));

    let other_spec = find_job_spec(DISCOVER_FOR_PROJECTS_JOB, false)
        .ok_or("missing DiscoverTableUsageForProjects spec")?;
    assert!(exec_free
        .execute(other_spec, &make_ctx(other_spec.name, json!({})))
        .await
        .is_err());

    // TableUsageExecutor: queue for projects, missing projectId, missing ClickHouse, and live ClickHouse.
    let usage_exec_no_ch = TableUsageExecutor::new(deps_no_ch);
    let queued_res = usage_exec_no_ch
        .execute(other_spec, &make_ctx(DISCOVER_FOR_PROJECTS_JOB, json!({})))
        .await?;
    assert!(queued_res.records_processed >= 1);

    let spec_discover =
        find_job_spec(DISCOVER_JOB, false).ok_or("missing DiscoverTableUsage spec")?;
    let no_proj = usage_exec_no_ch
        .execute(spec_discover, &make_ctx(DISCOVER_JOB, json!({})))
        .await?;
    assert!(no_proj.summary.contains("names no project"));
    assert!(usage_exec_no_ch
        .execute(
            spec_discover,
            &make_ctx(DISCOVER_JOB, json!({ "projectId": project_id.to_string() })),
        )
        .await
        .is_err());

    // With live ClickHouse: run both CollectStore and DiscoverTableUsage end-to-end!
    if let Some(ch_db) = TestClickHouseDatabase::reserve()? {
        let srv = ch_db.server();
        let mut ch_cfg = ClickHouseConfig::new(&srv.base_url);
        ch_cfg.database = ch_db.database().to_string();
        ch_cfg.username = srv.username.clone();
        ch_cfg.password = srv.password.clone();
        let ch = ClickHouseClient::new(ch_cfg)?;
        let target = ClusterTarget::new(ch_db.database(), "oneuptime", None)?;
        ch.execute_on_server(&format!(
            "CREATE DATABASE IF NOT EXISTS `{}` ON CLUSTER 'oneuptime'",
            ch_db.database()
        ))
        .await?;
        let tables = [
            "MetricItemV3Local",
            "SpanItemV3Local",
            "MetricItemV3",
            "SpanItemV3",
        ];
        for object in ClickHouseBaseline::embedded()?
            .objects()
            .iter()
            .filter(|object| tables.contains(&object.name()))
        {
            ch.execute_on_server(&target.render(object)).await?;
        }
        let mut deps_ch = ExecutorDeps::new(pool.clone(), Arc::clone(&service), Arc::clone(&cache))
            .with_clickhouse(ch.clone());
        deps_ch.trial_gate = Arc::new(NothingHeldBack);

        let collect_exec = DataStoreScannerExecutor::new(deps_ch.clone());
        let collected_res = collect_exec
            .execute(
                spec_collect,
                &make_ctx(
                    spec_collect.name,
                    json!({
                        "projectId": project_id.to_string(),
                        "dataStoreId": store_id.to_string()
                    }),
                ),
            )
            .await?;
        assert!(collected_res.summary.contains("collected"));

        // EgressDatabaseHostGuard always refuses loopback (127.0.0.1) so the store records Failed with SSRF message.
        let (status, msg): (Option<String>, Option<String>) = sqlx::query_as(
            r#"SELECT "tableHealthStatus", "tableHealthMessage" FROM "DataStore" WHERE "_id" = $1"#,
        )
        .bind(store_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(status.as_deref(), Some("Failed"));
        assert!(msg
            .as_deref()
            .is_some_and(|m| m.contains("127.0.0.1") || m.contains("not allowed")));

        // Populate tableHealthTarget so TableUsageDiscovery actually queries ClickHouse.
        sqlx::query(
            r#"UPDATE "DataStore" SET "tableHealthTarget" = '{"host":"db.example.com","databaseName":"app"}'::jsonb
               WHERE "_id" = $1"#,
        )
        .bind(store_id)
        .execute(&pool)
        .await?;

        let usage_exec = TableUsageExecutor::new(deps_ch);
        let disc_res = usage_exec
            .execute(
                spec_discover,
                &make_ctx(DISCOVER_JOB, json!({ "projectId": project_id.to_string() })),
            )
            .await?;
        assert!(disc_res.summary.contains(&project_id.to_string()));

        // Exercise discover_project_spans error-retention branch using a nonexistent ClickHouse DB for table_usage
        // while trace_jobs runs cleanly against the real ClickHouse!
        let mut bad_cfg = ClickHouseConfig::new(&srv.base_url);
        bad_cfg.database = "nonexistent_ch_db_for_test".to_string();
        bad_cfg.username = srv.username.clone();
        bad_cfg.password = srv.password.clone();
        let bad_ch = ClickHouseClient::new(bad_cfg)?;
        let bad_usage = TableUsageDiscovery {
            pool: pool.clone(),
            clickhouse: bad_ch,
            cache: None,
        };
        let writer = RecordingWriter::default();
        let good_trace = TraceJobDiscovery {
            pool: &pool,
            service: &service,
            clickhouse: &ch,
            writer: &writer,
            retention: ou_db_pg::monitor_metric_retention::MonitorMetricRetention::shared(),
        };
        assert!(
            discover_project_spans(&bad_usage, &good_trace, project_id, Utc::now())
                .await
                .is_err()
        );
    }

    Ok(())
}

#[derive(Debug)]
struct FailingMetricWriter;

#[async_trait]
impl MetricRowsWriter for FailingMetricWriter {
    async fn insert_rows(&self, _rows: &[Value]) -> Result<(), MetricWriteError> {
        Err(MetricWriteError("simulated clickhouse outage".to_string()))
    }

    async fn index_metrics(&self, _project_id: Uuid, _metrics: &[MetricDefinition]) {}
}

#[tokio::test]
async fn table_health_ingest_restored_many_column_changes_partial_lineage_spend_and_cb_metrics(
) -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    let store_id = Uuid::new_v4();
    let existing_id = Uuid::new_v4();
    let dropped_id = Uuid::new_v4();
    let pipe_id = Uuid::new_v4();
    project(&pool, project_id).await?;

    let now = Utc::now();
    sqlx::query(
        r#"INSERT INTO "DataStore" (_id, version, "projectId", name, "storeKey", kind, "isTableHealthEnabled")
           VALUES ($1, 1, $2, 'SnowDW', $3, 'Snowflake', true)"#,
    )
    .bind(store_id)
    .bind(project_id)
    .bind(format!("sf:{store_id}"))
    .execute(&pool)
    .await?;

    // One existing table (will stay in partial snapshot for lineage merging) and one dropped table
    // (will be restored with >20 new columns to exercise AssetRestored + summary feed line!).
    sqlx::query(
        r#"INSERT INTO "DataAsset" (_id, version, "projectId", "dataStoreId", "assetKey",
                                    "schemaName", name, "assetKind", "isDropped", columns,
                                    "lastCollectedAt", "lastChangedAt", "updateIntervalInSeconds")
           VALUES ($1, 1, $2, $3, 'raw.events', 'raw', 'events', 'Table', false,
                   '[{"name":"id","dataType":"int","isNullable":false,"position":1}]'::jsonb,
                   $5, $5, 60),
                  ($4, 1, $2, $3, 'pub.metrics', 'pub', 'metrics', 'Table', true,
                   '[{"name":"id","dataType":"int","isNullable":false,"position":1}]'::jsonb,
                   $5, $5, 60)"#,
    )
    .bind(existing_id)
    .bind(project_id)
    .bind(store_id)
    .bind(dropped_id)
    .bind(now - chrono::Duration::hours(5))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "DataPipeline" (_id, version, "projectId", "pipelineKey", "jobName", "jobNamespace",
                                       "circuitBreakerStopsOnLateTables")
           VALUES ($1, 1, $2, 'prod/nightly_dw', 'nightly_dw', 'prod', true)"#,
    )
    .bind(pipe_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let service = pg_service(&pool);
    let writer = RecordingWriter::default();
    let store = IngestStore {
        id: store_id,
        project_id,
        name: "SnowDW".to_string(),
        kind: "Snowflake".to_string(),
    };
    let ctx = IngestContext {
        pool: &pool,
        service: &service,
        writer: &writer,
        watched_tables: &NoWatchedTableLimit,
    };

    // 25 columns on restored table -> 24 column changes (> MAX_COLUMN_FEED_ITEMS_PER_TABLE = 20)!
    let mut cols: Vec<DataAssetColumn> = vec![DataAssetColumn {
        name: "id".to_string(),
        data_type: "int".to_string(),
        is_nullable: false,
        position: 1,
    }];
    for i in 1..=24 {
        cols.push(DataAssetColumn {
            name: format!("col_{i}"),
            data_type: "text".to_string(),
            is_nullable: true,
            position: (i + 1) as u64,
        });
    }

    let mut snapshot = TableHealthSnapshot {
        engine: "snowflake".to_string(),
        collected_at: now,
        tables: vec![CollectedTable {
            schema: "pub".to_string(),
            name: "metrics".to_string(),
            kind: "Table".to_string(),
            estimated_rows: Some(100),
            size_in_bytes: Some(4096),
            write_count: Some(10),
            seconds_since_change: Some(30),
            read_count: Some(5),
            seconds_since_read: Some(15),
            columns: Some(cols),
            columns_are_inferred: false,
            is_change_time_from_data: false,
            columns_not_read: false,
            entity_set_name: None,
        }],
        is_complete: false, // Partial snapshot exercises merging existing non-dropped assets for lineage!
        warnings: Vec::new(),
        target: Some(TableHealthTarget {
            database_name: Some("DW".to_string()),
            host: Some("acme.snowflakecomputing.com".to_string()),
            port: Some(443),
        }),
        check_results: None,
        seconds_since_stats_reset: None,
        lineage: Some(vec![CollectedLineageEdge {
            source: "Query History".to_string(),
            upstream_database: None,
            upstream_schema: "raw".to_string(),
            upstream_table: "events".to_string(),
            downstream_schema: "pub".to_string(),
            downstream_table: "metrics".to_string(),
            seconds_since_seen: Some(120),
            seen_by: Some("etl".to_string()),
            column_mappings: Vec::new(),
        }]),
        is_view_lineage_complete: false,
        spend: Some(vec![CollectedJobSpend {
            job_key: "q1".to_string(),
            name: "build_metrics".to_string(),
            user: Some("etl".to_string()),
            warehouse: Some("WH_M".to_string()),
            team: Some("data".to_string()),
            runs: 3,
            failed_runs: 0,
            credits: Some(1.5),
            bytes_billed: None,
            written_tables: vec![WrittenTableRef {
                schema: "pub".to_string(),
                table: "metrics".to_string(),
            }],
            seconds_since_last_run: Some(60),
        }]),
        skipped_tables: None,
        unwatched_tables: None,
    };

    let res = record_snapshot(&ctx, &store, &mut snapshot)
        .await
        .map_err(std::io::Error::other)?;
    assert_eq!(res.restored, 1);
    assert_eq!(res.schema_changes, 24);
    assert!(res.metric_rows > 0);

    // Verify AssetRestored feed AND "more column changes" summary feed were written.
    let feed_texts: Vec<String> = sqlx::query_scalar(
        r#"SELECT "feedInfoInMarkdown" FROM "DataAssetFeed" WHERE "dataAssetId" = $1"#,
    )
    .bind(dropped_id)
    .fetch_all(&pool)
    .await?;
    assert!(feed_texts.iter().any(|m| m.contains("is back in")));
    assert!(feed_texts.iter().any(|m| m.contains("more column changes")));

    // Exercise CircuitBreaker::write_metric (both succeeding writer and failing writer error log!).
    let root = ou_db_pg::InteractionProps::root();
    let master = CallerPrincipal {
        kind: CredentialKind::MasterApiKey,
        user_id: None,
        user_name: None,
        project_id: Some(project_id.to_string()),
        permissions: std::collections::HashSet::new(),
        project_wide_permissions: std::collections::HashSet::new(),
        blocked_permissions: std::collections::HashSet::new(),
        label_blocked_permissions: std::collections::HashSet::new(),
        is_master_admin: true,
        is_project_member: true,
        is_read_only: false,
    };
    let scope = ReadScope::of(&service, project_id, &root, &master)?;
    let req = CircuitBreakerRequest {
        pipeline: Some("prod/nightly_dw".to_string()),
        tables: vec!["raw.events".to_string()],
        stops_on_late_tables: Some(true),
        is_dry_run: false,
        fail_with_status_code: false,
    };
    let cb_ok = CircuitBreaker {
        service: &service,
        pool: &pool,
        scope: &scope,
        writer: Some(&writer),
        now,
    };
    let ans_ok = cb_ok.ask(&req).await?;
    assert_eq!(ans_ok["verdict"], json!("stop"));
    assert_eq!(switched_off_answer(&req, now)["isSwitchedOff"], json!(true));

    let fail_writer = FailingMetricWriter;
    let cb_fail = CircuitBreaker {
        service: &service,
        pool: &pool,
        scope: &scope,
        writer: Some(&fail_writer),
        now,
    };
    let ans_fail = cb_fail.ask(&req).await?;
    assert_eq!(ans_fail["verdict"], json!("stop"));

    // Exercise claim_and_queue_due_stores immediate deadline pass + CollectionContext Debug +
    // live PG collect_table_health with freshness_reads (None SQL & error SQL) & busy check!
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    assert_eq!(claim_and_queue_due_stores(&pool, &|| true).await?, 0);
    let col_ctx = CollectionContext {
        pool: &pool,
        service: &service,
        cache: &LocalCacheBackend::new(16),
        writer: &writer,
        watched_tables: &NoWatchedTableLimit,
        guard: &LocalGuard,
        encryption_secret: SECRET,
        previous_encryption_secret: None,
        transport: None,
        clouds: None,
    };
    assert!(format!("{col_ctx:?}").contains("CollectionContext"));

    let mut approved = ApprovedHosts::default();
    approved.approve("127.0.0.1", vec![std::net::IpAddr::from([127, 0, 0, 1])]);
    let mut th_opts = TableHealthCollectOptions::new();
    th_opts.wait_when_busy = true;
    th_opts.freshness_reads = vec![
        ou_domain_platform::data_observability::check_planner::PlannedFreshnessRead {
            table_key: "public.no_sql".to_string(),
            sql: None,
            params: Vec::new(),
        },
        ou_domain_platform::data_observability::check_planner::PlannedFreshnessRead {
            table_key: "public.bad_fresh".to_string(),
            sql: Some("SELECT MAX(nonexistent_col) AS value FROM nonexistent_tbl_xyz".to_string()),
            params: Vec::new(),
        },
    ];
    let pg_snap = collect_table_health("postgresql", _db.url(), &approved, &th_opts)
        .await
        .map_err(std::io::Error::other)?;
    assert!(pg_snap
        .warnings
        .iter()
        .any(|w| w.contains("freshness column")));

    Ok(())
}
