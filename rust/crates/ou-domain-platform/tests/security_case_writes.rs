//! A `SecurityCase` written through `PgService` and the server's security hooks on the test
//! PostgreSQL, as the case form and the API write one: a title trimmed and never empty, a status
//! and a priority changed but never cleared, a verdict of the four, entities a list of
//! `{ type, value }` kept once each, ATT&CK ids as the matrix names them, and a project with no
//! status or priority to open a case at said so. Node's `SecurityCaseService.normalizeWrite` is
//! the reference.

use ou_db_pg::{
    DbError, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, PlanType,
    SqlxPgExecutor, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_domain_platform::security_data_hooks::security_case::{
    CASE_ENTITIES_REFUSED, CASE_TITLE_REQUIRED, CASE_VERDICT_REFUSED,
};
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_jobs::PgJobQueue;
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn service(pool: &PgPool) -> TestResult<PgService> {
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &SecurityDataHookDeps::new(Some(pool.clone()), None),
    )?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            encryption_secret: "security-case-writes-test-encryption-secret-01".to_string(),
            ..PgServiceConfig::default()
        },
    ))
}

fn cases() -> TestResult<&'static PgTableDescriptor> {
    ou_db_pg::metadata::find_table("SecurityCase").ok_or_else(|| "no SecurityCase table".into())
}

/// A project, with a new status and a priority when `with_values`, on a database whose worker
/// queue is there to take what a case queues.
async fn seed_project(pool: &PgPool, with_values: bool) -> TestResult<Uuid> {
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Cases', $2, NOW(), NOW())"#,
    )
    .bind(project)
    .bind(format!("cases-{}", project.simple()))
    .execute(pool)
    .await?;
    if with_values {
        sqlx::query(
            r#"INSERT INTO "SecurityCaseStatus" ("_id", "version", "projectId", "name", "slug", "color", "isNewStatus", "order", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'New', 'new', '#ef4444', true, 1, 'System', NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "SecurityCasePriority" ("_id", "version", "projectId", "name", "slug", "color", "isMediumPriority", "order", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Medium', 'medium', '#f97316', true, 1, 'System', NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .execute(pool)
        .await?;
    }
    Ok(project)
}

/// A Security Admin of `project`, signed in.
fn security_admin(project: Uuid) -> InteractionProps {
    let project = project.to_string();
    let mut props = InteractionProps::for_user(Uuid::new_v4().to_string(), Some(&project));
    props.current_plan = Some(PlanType::Enterprise);
    props.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: vec![project.clone()],
        global_permissions: Vec::new(),
    });
    props.user_tenant_access_permission.insert(
        project,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("SecurityAdmin")],
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

fn record(entries: Value) -> Map<String, Value> {
    entries.as_object().cloned().unwrap_or_default()
}

fn refusal<T>(result: Result<T, DbError>) -> String {
    match result {
        Err(DbError::BadData(message)) => message,
        Err(other) => format!("unexpected error: {other}"),
        Ok(_) => "saved".to_string(),
    }
}

/// A case's title, verdict, entities and ATT&CK ids, as stored.
async fn stored(
    pool: &PgPool,
    id: Uuid,
) -> TestResult<(String, Option<String>, Value, Value, Value)> {
    Ok(sqlx::query_as(
        r#"SELECT "title", "verdict", COALESCE("entities", 'null'::jsonb), COALESCE("mitreTactics", 'null'::jsonb), COALESCE("mitreTechniques", 'null'::jsonb) FROM "SecurityCase" WHERE "_id" = $1"#,
    )
    .bind(id)
    .fetch_one(pool)
    .await?)
}

async fn count(pool: &PgPool, project: Uuid) -> TestResult<i64> {
    Ok(
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "SecurityCase" WHERE "projectId" = $1"#)
            .bind(project)
            .fetch_one(pool)
            .await?,
    )
}

#[tokio::test]
async fn a_case_is_written_the_one_way_node_wrote_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool, true).await?;
    let service = service(&pool)?;
    let table = cases()?;
    let admin = security_admin(project);
    let create = |data: Value| {
        let mut data = record(data);
        data.insert("projectId".to_string(), json!(project.to_string()));
        service.create(table, data, &admin, Vec::new())
    };

    let created = create(json!({
        "title": "  Brute force on vpn-1  ",
        "entities": [
            { "type": "Other", "value": "vpn-1.example.com" },
            { "type": "Host", "value": "VPN-1.example.com" },
            { "type": "IP Address", "value": "203.0.113.7" },
            { "value": 7 },
            "203.0.113.8",
        ],
        "mitreTactics": [" credential access ", "TA0006", "Not a tactic", 3],
        "mitreTechniques": ["t1110.003", "T9999"],
    }))
    .await?;
    let id = created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok())
        .ok_or("no id")?;
    let (title, verdict, entities, tactics, techniques) = stored(&pool, id).await?;
    assert_eq!(title, "Brute force on vpn-1");
    assert_eq!(verdict, None);
    assert_eq!(
        entities,
        json!([
            { "type": "Host", "value": "vpn-1.example.com" },
            { "type": "IP Address", "value": "203.0.113.7" },
        ])
    );
    assert_eq!(tactics, json!(["TA0006"]));
    assert_eq!(techniques, json!(["T1110.003"]));

    // What a create refuses, in Node's words, stores nothing.
    for (data, words) in [
        (json!({ "title": "" }), CASE_TITLE_REQUIRED.to_string()),
        (json!({ "title": "   " }), CASE_TITLE_REQUIRED.to_string()),
        (
            json!({ "title": "t", "securityCaseStatusId": null }),
            "A case always has a status: choose another one instead of clearing it.".to_string(),
        ),
        (
            json!({ "title": "t", "securityCasePriority": null }),
            "A case always has a priority: choose another one instead of clearing it.".to_string(),
        ),
        (
            json!({ "title": "t", "entities": "vpn-1" }),
            CASE_ENTITIES_REFUSED.to_string(),
        ),
    ] {
        assert_eq!(refusal(create(data.clone()).await), words, "{data}");
    }
    assert_eq!(count(&pool, project).await?, 1);

    // An edit is held to the same.
    let update = |data: Value| service.update_one_by_id(table, id, record(data), None, &admin);
    for (data, words) in [
        (json!({ "title": " " }), CASE_TITLE_REQUIRED.to_string()),
        (
            json!({ "securityCasePriorityId": null }),
            "A case always has a priority: choose another one instead of clearing it.".to_string(),
        ),
        (
            json!({ "securityCaseStatus": null }),
            "A case always has a status: choose another one instead of clearing it.".to_string(),
        ),
        (
            json!({ "verdict": "Mostly Harmless" }),
            CASE_VERDICT_REFUSED.to_string(),
        ),
        (
            json!({ "entities": { "type": "IP Address", "value": "203.0.113.9" } }),
            CASE_ENTITIES_REFUSED.to_string(),
        ),
    ] {
        assert_eq!(refusal(update(data.clone()).await), words, "{data}");
    }
    assert_eq!(stored(&pool, id).await?.0, "Brute force on vpn-1");
    update(json!({ "title": " Renamed ", "mitreTactics": "TA0006", "entities": [] })).await?;
    let (title, _, entities, tactics, _) = stored(&pool, id).await?;
    assert_eq!(
        (title.as_str(), entities, tactics),
        ("Renamed", json!([]), json!([]))
    );
    Ok(())
}

#[tokio::test]
async fn a_project_with_no_status_or_priority_to_open_a_case_at_says_so() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool, false).await?;
    let service = service(&pool)?;
    let refused = service
        .create(
            cases()?,
            record(json!({ "projectId": project.to_string(), "title": "Suspicious login" })),
            &security_admin(project),
            Vec::new(),
        )
        .await;
    assert_eq!(
        refusal(refused),
        "This project has no case status to open a case at. Add one under Security Events > Settings."
    );
    assert_eq!(count(&pool, project).await?, 0);
    Ok(())
}
