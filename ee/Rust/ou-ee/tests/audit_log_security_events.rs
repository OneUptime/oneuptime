//! Whoever works in a project made on the Enterprise Edition hears of what its audit log says
//! (#17114): a new API key there is a security event. Everything on the way runs as the server
//! runs it: the project's defaults, the recorder of the audit log, the scan of what is watched.

use chrono::{Duration as ChronoDuration, SecondsFormat, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{format_clickhouse_datetime, ClickHouseClient};
use ou_db_pg::enterprise_features::EnterpriseFeatures;
use ou_db_pg::{
    find_table, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
    UserGlobalAccessPermission,
};
use ou_domain_core::hooks::{register_model_hooks_with_deps, CoreHookDeps};
use ou_domain_platform::security_telemetry_scan::scan_telemetry_for_security_events;
use ou_ee::governance::{PgAuditLogRecorder, AUDIT_LOG_CH_TABLE};
use ou_ee::license::{
    InMemoryLicenseInputsLoader, LicenseInputs, LicenseProvider, TrustedLicenseKeyRing,
};
use ou_model_hooks::ModelHookDeps;
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// What a new project's sources are read from, and where what they find is stored.
const TABLES: [&str; 5] = [
    "SpanItemV3",
    "NetworkFlowV1",
    AUDIT_LOG_CH_TABLE,
    "RumSessionV1",
    "SecurityEventItemV1",
];

/// The Enterprise Edition, whatever its license covers.
#[derive(Debug)]
struct EnterpriseEdition;

impl EnterpriseFeatures for EnterpriseEdition {
    fn is_feature_active(&self, _feature: &str) -> bool {
        false
    }

    fn is_enterprise_edition(&self) -> bool {
        true
    }
}

/// The service an Enterprise server in its trial writes everybody's changes with.
fn enterprise_service(pool: &PgPool, clickhouse: &ClickHouseClient) -> Result<PgService, String> {
    let mut hooks = PgHookRegistry::new();
    let core = CoreHookDeps {
        enterprise_features: Some(Arc::new(EnterpriseEdition)),
        ..CoreHookDeps::default()
    };
    register_model_hooks_with_deps(&mut hooks, core).map_err(|e| e.to_string())?;
    let deps = ModelHookDeps::new().with_postgres(pool.clone());
    ou_model_hooks::register_model_hooks(&mut hooks, &deps).map_err(|e| e.to_string())?;
    let license = Arc::new(LicenseProvider::new(
        Arc::new(InMemoryLicenseInputsLoader::new(LicenseInputs {
            enterprise_edition_first_seen_at: Some(Utc::now()),
            ..LicenseInputs::default()
        })),
        TrustedLicenseKeyRing::empty(),
    ));
    let recorder = PgAuditLogRecorder::new(pool.clone(), clickhouse.clone(), license, false);
    let config = PgServiceConfig {
        hooks,
        audit_emitter: Some(Arc::new(recorder)),
        ..PgServiceConfig::default()
    };
    let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
    Ok(PgService::new(executor, config))
}

/// Makes a record of `table` with `data`, and answers its id.
async fn create(
    service: &PgService,
    table: &str,
    data: Value,
    props: &InteractionProps,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    let table = find_table(table).ok_or("no such table")?;
    let data: Map<String, Value> = serde_json::from_value(data)?;
    let created = service.create(table, data, props, Vec::new()).await?;
    let id = created.record["_id"].as_str().ok_or("no id")?;
    Ok(Uuid::parse_str(id)?)
}

#[tokio::test]
async fn an_api_key_made_in_a_new_project_is_a_security_event() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    ou_jobs::PgJobQueue::new(pool.clone())
        .ensure_schema()
        .await?;
    let alice = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" (_id, version, name, email, slug)
           VALUES ($1, 1, 'Alice', 'alice@example.com', 'alice')"#,
    )
    .bind(alice)
    .execute(&pool)
    .await?;
    let mut by_alice = InteractionProps::for_user(alice.to_string(), None::<String>);
    by_alice.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: Vec::new(),
        global_permissions: vec!["User".to_string(), "CurrentUser".to_string()],
    });

    // She makes a project, turns its audit log on, and gives a deploy job a key.
    let service = enterprise_service(&pool, &ch)?;
    let project = create(
        &service,
        "Project",
        json!({ "name": "Payments" }),
        &by_alice,
    )
    .await?;
    sqlx::query(r#"UPDATE "Project" SET "enableAuditLogs" = true WHERE _id = $1"#)
        .bind(project)
        .execute(&pool)
        .await?;
    // For a minute, the server that made the project remembers that it had no audit log.
    let service = enterprise_service(&pool, &ch)?;
    let key = json!({
        "projectId": project.to_string(),
        "name": "deploy-bot",
        "expiresAt": (Utc::now() + ChronoDuration::days(30)).to_rfc3339(),
    });
    create(&service, "ApiKey", key, &by_alice.on_behalf_of()).await?;

    // The scan reads whole windows of five minutes: all of this was six minutes ago.
    let now = Utc::now();
    let entry: Value = sqlx::query_scalar(
        r#"SELECT "entry" FROM "ou_jobs", jsonb_array_elements("payload"::jsonb -> 'data' -> 'rows') "entry"
           WHERE "queue" = 'AuditLogWrite' AND "entry" ->> 'resourceType' = 'API Key'"#,
    )
    .fetch_one(&pool)
    .await?;
    let mut stored: Map<String, Value> = serde_json::from_value(entry)?;
    let made_at = format_clickhouse_datetime(now - ChronoDuration::minutes(6));
    stored.insert("createdAt".to_string(), json!(made_at));
    let stored = Value::Object(stored).to_string();
    ch.insert_json_each_row_bytes(AUDIT_LOG_CH_TABLE, stored.as_bytes())
        .await?;
    let cursor = now - ChronoDuration::minutes(8);
    sqlx::query(r#"UPDATE "SecurityTelemetrySource" SET "cursor" = $2 WHERE "projectId" = $1"#)
        .bind(project)
        .bind(cursor.to_rfc3339_opts(SecondsFormat::Millis, true))
        .execute(&pool)
        .await?;

    let service = Arc::new(service);
    let cache = Arc::new(LocalCacheBackend::new(1024));
    let deps = ExecutorDeps::new(pool.clone(), service, cache)
        .with_clickhouse(ch.clone())
        .with_enterprise_edition(true);
    let summary = scan_telemetry_for_security_events(&deps, Duration::from_secs(300)).await?;
    assert_eq!(
        (summary.sources_failed, summary.events_found),
        (0, 1),
        "{summary:?}"
    );
    let events: Vec<Value> = ch
        .query_json_rows("SELECT toString(projectId) AS project, message FROM SecurityEventItemV1")
        .await?;
    assert_eq!(
        events,
        [json!({
            "project": project.to_string(),
            "message": "alice@example.com created an API key",
        })]
    );
    Ok(())
}
