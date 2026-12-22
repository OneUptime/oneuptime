use std::sync::Arc;

use ou_base_api::InMemoryAuthResolver;
use ou_db_pg::{
    InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission,
};
use uuid::Uuid;

use super::*;
use crate::billing::{AiBilling, RechargeGuard};
use crate::code_task::CodeTaskApiState;
use crate::daily_usage::AiDailyUsageCounter;
use crate::store::pg::PgAiStore;
use crate::usage::AiUsage;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[tokio::test]
async fn declared_code_changes_covers_failed_and_private_subject_refusal() -> TestResult {
    let err = failed(sqlx::Error::RowNotFound);
    assert!(err.to_string().contains("declared code change"));

    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let ai_store = Arc::new(PgAiStore::new(pool.clone(), Arc::clone(&db)));
    let usage = AiUsage::new(
        ai_store.clone(),
        ai_store.clone(),
        ai_store.clone(),
        AiDailyUsageCounter::without_valkey(),
        false,
    );
    let billing = AiBilling::new(
        ai_store.clone(),
        RechargeGuard::without_valkey(),
        false,
        None,
    );
    let state = CodeTaskApiState::new(
        Arc::new(InMemoryAuthResolver::new("jwt-dcc")),
        Arc::clone(&db),
        pool.clone(),
        ai_store.clone(),
        ai_store,
        usage,
        billing,
    );

    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let inc_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let inc_id = Uuid::new_v4();
    let label_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'DccProj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("dcc-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
           VALUES ($1, 1, $2, 'Secret', 'secret', '#ff0000')"#,
    )
    .bind(label_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Open', 'open', '#ff0000', 1)"#,
    )
    .bind(inc_state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev1', 'sev1', '#ff0000', 1)"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" (
               "_id", "version", "projectId", "title", "slug", "currentIncidentStateId",
               "incidentSeverityId", "incidentNumber", "isPrivate"
           ) VALUES ($1, 1, $2, 'Private Outage', 'priv-outage', $3, $4, 1, TRUE)"#,
    )
    .bind(inc_id)
    .bind(project_id)
    .bind(inc_state)
    .bind(inc_sev)
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "IncidentLabel" ("incidentId", "labelId") VALUES ($1, $2)"#)
        .bind(inc_id)
        .bind(label_id)
        .execute(&pool)
        .await?;

    // Caller with a label-scoped RunbookExecution permission on a DIFFERENT label ->
    // narrows_writes is true, private_record_reached is false -> private_record_refusal (NotAuthorized)!
    let other_label = Uuid::new_v4();
    let mut scoped_props = InteractionProps {
        tenant_id: Some(project_id.to_string()),
        user_id: Some(user_id.to_string()),
        ..InteractionProps::default()
    };
    scoped_props.is_root = false;
    scoped_props.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission {
                permission: "CreateRunbookExecution".to_string(),
                label_ids: vec![other_label.to_string()],
                is_block_permission: false,
                scope: None,
                team_id: None,
                team_name: None,
            }],
            is_sso_sign_in_awaited: false,
        },
    );

    let uid_str = user_id.to_string();
    let fix_inc = Fix {
        id: Uuid::new_v4(),
        incident_id: Some(inc_id),
        alert_id: None,
    };
    let fix_none = Fix {
        id: Uuid::new_v4(),
        incident_id: None,
        alert_id: None,
    };

    assert_reaches_fix_subject(&state, &scoped_props, project_id, &uid_str, &fix_none).await?;

    let res_inc =
        assert_reaches_fix_subject(&state, &scoped_props, project_id, &uid_str, &fix_inc).await;
    assert!(matches!(res_inc, Err(DbError::NotAuthorized(_))));

    // Root props reaches any record
    let mut root = InteractionProps::root();
    root.tenant_id = Some(project_id.to_string());
    assert_reaches_fix_subject(&state, &root, project_id, &uid_str, &fix_inc).await?;

    Ok(())
}
