//! Live PostgreSQL + Cache regression tests for Audit Round 4 Fixer W2 (`ou-domain-core`).

use ou_cache::LocalCacheBackend;
use ou_db_pg::metadata::find_table;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    AccessChangeRelay, DbError, InteractionProps, PermissionRefreshRelay, PgHookRegistry,
    PgService, PgServiceConfig, PlanType, SqlxPgExecutor, UpdateBy, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_core::hooks::{
    register_model_hooks_with_billing_and_limits, ProjectBillingConfig,
};
use ou_domain_core::network_parity::register_network_hooks;
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use ou_testkit::or_skip;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn obj(value: Value) -> TestResult<Map<String, Value>> {
    value
        .as_object()
        .cloned()
        .ok_or_else(|| "expected JSON object".into())
}

fn id_of(record: &Map<String, Value>) -> TestResult<String> {
    Ok(record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("missing _id")?
        .to_string())
}

fn production_composed_service(
    pool: &PgPool,
    cache: Arc<LocalCacheBackend>,
) -> TestResult<PgService> {
    let mut registry = PgHookRegistry::new();
    let deps = ModelHookDeps::new()
        .with_postgres(pool.clone())
        .with_cache(cache.clone());
    register_model_hooks(&mut registry, &deps)?;

    let billing = ProjectBillingConfig {
        cache: Some(cache),
        pool: Some(pool.clone()),
        ..Default::default()
    };
    register_model_hooks_with_billing_and_limits(
        &mut registry,
        PermissionRefreshRelay::new(),
        AccessChangeRelay::new(),
        billing,
        None,
    )?;
    register_network_hooks(&mut registry)?;

    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: registry,
            ..Default::default()
        },
    ))
}

fn member_props(user_id: &str, project_id: &str, permissions: &[&str]) -> InteractionProps {
    let mut props = InteractionProps::for_user(user_id, Some(project_id));
    props.current_plan = Some(PlanType::Enterprise);
    props.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: permissions
                .iter()
                .map(|p| UserPermission::allow(*p))
                .collect(),
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

async fn create_row(
    svc: &PgService,
    table_name: &str,
    data: Value,
    props: &InteractionProps,
) -> Result<Map<String, Value>, DbError> {
    let table = find_table(table_name)
        .ok_or_else(|| DbError::Database(format!("missing table {table_name}")))?;
    let map = data.as_object().cloned().unwrap_or_default();
    svc.create(table, map, props, Vec::new())
        .await
        .map(|res| res.record)
}

async fn seed_project_and_user(pool: &PgPool, svc: &PgService) -> TestResult<(String, String)> {
    let project = create_row(
        svc,
        "Project",
        json!({ "name": format!("A4 W2 Domain {}", Uuid::new_v4().simple()) }),
        &InteractionProps::root(),
    )
    .await?;
    let project_id = id_of(&project)?;

    let user_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "isMasterAdmin", "isBlocked")
           VALUES ($1, 1, 'A4 Domain Owner', $2, $3, false, false)"#,
    )
    .bind(user_id)
    .bind(format!("a4-domain-{}@example.com", user_id.simple()))
    .bind(format!("a4-domain-{}", user_id.simple()))
    .execute(pool)
    .await?;

    Ok((project_id, user_id.to_string()))
}

#[tokio::test]
async fn a4_t2_01_non_root_network_site_and_device_updates_persist_server_set_columns()
-> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let svc = production_composed_service(&pool, cache)?;
    let (project_id, user_id) = seed_project_and_user(&pool, &svc).await?;
    let net_admin = member_props(&user_id, &project_id, &["NetworkAdmin"]);

    // 1. NetworkSite: non-root reparent sets materializedPath and depth via server_set_columns.
    let parent = create_row(
        &svc,
        "NetworkSite",
        json!({ "projectId": project_id, "name": "HQ" }),
        &InteractionProps::root(),
    )
    .await?;
    let parent_id = id_of(&parent)?;
    let child = create_row(
        &svc,
        "NetworkSite",
        json!({ "projectId": project_id, "name": "Floor 2" }),
        &InteractionProps::root(),
    )
    .await?;
    let child_id = Uuid::parse_str(&id_of(&child)?)?;

    let site_table = find_table("NetworkSite").ok_or("missing NetworkSite")?;
    let updated = svc
        .update_by(
            site_table,
            UpdateBy::by_id(
                child_id,
                obj(json!({ "parentSiteId": parent_id }))?,
                net_admin.clone(),
            ),
        )
        .await?;
    assert_eq!(updated, 1);

    let site_row = sqlx::query(
        r#"SELECT "materializedPath", "depth" FROM "NetworkSite" WHERE "_id" = $1"#,
    )
    .bind(child_id)
    .fetch_one(&pool)
    .await?;
    let expected_path = format!("/{parent_id}/{child_id}/");
    assert_eq!(
        site_row
            .get::<Option<String>, _>("materializedPath")
            .as_deref()
            .map(str::to_ascii_lowercase),
        Some(expected_path.to_ascii_lowercase())
    );
    assert_eq!(site_row.get::<Option<i32>, _>("depth"), Some(1));

    // Caller-supplied server-owned materializedPath must still be rejected for non-root.
    let direct_site_err = svc
        .update_by(
            site_table,
            UpdateBy::by_id(
                child_id,
                obj(json!({ "materializedPath": "/tampered/" }))?,
                net_admin.clone(),
            ),
        )
        .await;
    assert!(
        direct_site_err.is_err(),
        "non-root caller directly writing materializedPath must still be rejected"
    );

    // 2. NetworkDevice: non-root poll config change sets nextPollAt via server_set_columns.
    let device = create_row(
        &svc,
        "NetworkDevice",
        json!({
            "projectId": project_id,
            "name": "Core Switch",
            "hostname": "10.0.0.1",
            "monitoringMethod": "Probe",
        }),
        &InteractionProps::root(),
    )
    .await?;
    let device_id = Uuid::parse_str(&id_of(&device)?)?;
    let future_poll = chrono::Utc::now() + chrono::Duration::days(7);
    sqlx::query(r#"UPDATE "NetworkDevice" SET "nextPollAt" = $2 WHERE "_id" = $1"#)
        .bind(device_id)
        .bind(future_poll)
        .execute(&pool)
        .await?;

    let device_table = find_table("NetworkDevice").ok_or("missing NetworkDevice")?;
    let updated = svc
        .update_by(
            device_table,
            UpdateBy::by_id(
                device_id,
                obj(json!({ "hostname": "10.0.0.2" }))?,
                net_admin.clone(),
            ),
        )
        .await?;
    assert_eq!(updated, 1);

    let next_poll_at: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar(r#"SELECT "nextPollAt" FROM "NetworkDevice" WHERE "_id" = $1"#)
            .bind(device_id)
            .fetch_one(&pool)
            .await?;
    assert!(
        next_poll_at < future_poll - chrono::Duration::days(6),
        "NetworkDevice non-root poll config update must reset nextPollAt to now (got {next_poll_at})"
    );

    // Caller-supplied server-owned nextPollAt must still be rejected for non-root.
    let direct_device_err = svc
        .update_by(
            device_table,
            UpdateBy::by_id(
                device_id,
                obj(json!({ "nextPollAt": "2030-01-01T00:00:00Z" }))?,
                net_admin,
            ),
        )
        .await;
    assert!(
        direct_device_err.is_err(),
        "non-root caller directly writing nextPollAt must still be rejected"
    );

    Ok(())
}
