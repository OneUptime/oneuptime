use std::sync::Arc;

use ou_db_pg::on_call_run_feed::OnCallRunFeedRelay;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::SetUpPaging;
use crate::setup_actions::plan_limits::PlanLimits;
use crate::setup_actions::{SetupAction, SetupActionContext, ToolRefusal};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn obj(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

#[tokio::test]
async fn set_up_paging_covers_metadata_prepare_check_and_execute() -> TestResult {
    let action = SetUpPaging;
    assert_eq!(action.name(), "set_up_paging");
    assert!(!action.description().is_empty());
    assert!(action.input_schema().is_object());
    assert_eq!(action.products(), &[ProductKey::OnCall]);
    assert!(action.plan_order() < u32::MAX);
    let _ = action.title(&Map::new());
    let base_perms = action.required_permission_groups(&Map::new());
    let esc_perms = action.required_permission_groups(&obj(json!({
        "escalateTo": ["Alice"],
        "repeatTimes": 2
    })));
    assert!(esc_perms.len() > base_perms.len());

    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let suffix = project_id.simple().to_string();

    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "slug", "name")
           VALUES ($1, 1, $2, $3, 'Page Owner')"#,
    )
    .bind(user_id)
    .bind(format!("pg-{suffix}@example.com"))
    .bind(format!("pg-{suffix}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'Paging Proj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("pg-proj-{suffix}"))
    .execute(&pool)
    .await?;

    let mut props = InteractionProps::root();
    props.tenant_id = Some(project_id.to_string());
    props.user_id = Some(user_id.to_string());
    let ctx = SetupActionContext {
        project_id,
        props,
        service: Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        )),
        pool: pool.clone(),
        language: None,
        planned: Vec::new(),
        billing_enabled: false,
        products: None,
        public_origin: None,
        plan_limits: PlanLimits::default(),
        is_outside_chat: false,
        run_feed: OnCallRunFeedRelay::default(),
        code_tasks: None,
        enterprise_features: None,
    };

    // Check refusal when nobody is named to page
    let nobody_refusal = action
        .check(&obj(json!({ "includeMe": false })), &ctx)
        .await;
    assert!(nobody_refusal.is_some());

    // Prepare with includeMe=true, unknown alsoPage + escalateTo + repeatTimes
    let prep = action
        .prepare(
            obj(json!({
                "includeMe": true,
                "alsoPage": ["Missing Person"],
                "escalateTo": ["Also Missing"],
                "afterMinutes": 10,
                "repeatTimes": 1
            })),
            &ctx,
        )
        .await;
    assert!(prep.words.title.is_some());
    assert!(action.check(&prep.arguments, &ctx).await.is_none());

    // Execute creates the policy
    let res = action
        .execute(&prep.arguments, &ctx)
        .await
        .map_err(|e| format!("execute set_up_paging: {e:?}"))?;
    assert_eq!(res.row_count, 1);
    assert!(res.card.is_some());
    // Nobody else and no team is paged, so neither is told.
    assert!(
        res.text_for_llm
            .contains(" | pagesThePersonAsking=true | runsFor=every new incident and alert"),
        "{}",
        res.text_for_llm
    );

    // Second check & execute refuse because project pages people already
    assert!(action.check(&prep.arguments, &ctx).await.is_some());
    assert!(action.execute(&prep.arguments, &ctx).await.is_err());

    // Unprivileged user without read permission gets Permission refusal from check
    let unpriv_ctx = SetupActionContext {
        props: InteractionProps::for_user(user_id.to_string(), Some(project_id.to_string())),
        ..ctx
    };
    let perm_refusal = action.check(&prep.arguments, &unpriv_ctx).await;
    assert_eq!(
        perm_refusal.and_then(|r| r.refusal),
        Some(ToolRefusal::Permission)
    );
    Ok(())
}
