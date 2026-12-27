use std::sync::Arc;

use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::{
    AddMonitorsToStatusPage, PublishStatusPage, ADD_MONITORS_TO_STATUS_PAGE, PUBLISH_STATUS_PAGE,
};
use crate::setup_actions::plan_limits::PlanLimits;
use crate::setup_actions::{PlannedCall, SetupAction, SetupActionContext};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn obj(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

#[tokio::test]
async fn publish_and_add_monitors_to_status_page_cover_prepare_check_and_execute() -> TestResult {
    let pub_action = PublishStatusPage;
    let add_action = AddMonitorsToStatusPage;
    assert_eq!(pub_action.name(), PUBLISH_STATUS_PAGE);
    assert!(!pub_action.description().is_empty());
    assert!(pub_action.input_schema().is_object());
    assert!(!pub_action
        .required_permission_groups(&Map::new())
        .is_empty());
    assert_eq!(pub_action.products(), &[ProductKey::StatusPages]);
    assert!(pub_action.plan_order() < add_action.plan_order());
    let _ = pub_action.title(&Map::new());

    assert_eq!(add_action.name(), ADD_MONITORS_TO_STATUS_PAGE);
    assert!(!add_action.description().is_empty());
    assert!(add_action.input_schema().is_object());
    assert!(!add_action
        .required_permission_groups(&Map::new())
        .is_empty());
    assert_eq!(add_action.products(), &[ProductKey::StatusPages]);
    let _ = add_action.title(&Map::new());
    let _ = add_action.title(&obj(json!({ "statusPage": "Acme Status" })));
    let _ = add_action.title(&obj(json!({ "statusPage": Uuid::new_v4().to_string() })));

    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let status_id = Uuid::new_v4();
    let mon1 = Uuid::new_v4();
    let mon2 = Uuid::new_v4();
    let suffix = project_id.simple().to_string();

    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "slug", "name")
           VALUES ($1, 1, $2, $3, 'SP User')"#,
    )
    .bind(user_id)
    .bind(format!("sp-{suffix}@example.com"))
    .bind(format!("sp-{suffix}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'Acme', $2)"#,
    )
    .bind(project_id)
    .bind(format!("sp-proj-{suffix}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "isOperationalState", "priority")
           VALUES ($1, 1, $2, 'Op', $3, '#00ff00', true, 1)"#,
    )
    .bind(status_id)
    .bind(project_id)
    .bind(format!("op-{suffix}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
           VALUES
             ($1, 1, $3, 'API', $4, 'Website', $6),
             ($2, 1, $3, 'Web', $5, 'Website', $6)"#,
    )
    .bind(mon1)
    .bind(mon2)
    .bind(project_id)
    .bind(format!("api-{suffix}"))
    .bind(format!("web-{suffix}"))
    .bind(status_id)
    .execute(&pool)
    .await?;

    let mut props = InteractionProps::root();
    props.tenant_id = Some(project_id.to_string());
    props.user_id = Some(user_id.to_string());
    let ctx = SetupActionContext {
        project_id,
        conversation: None,
        props,
        service: Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        )),
        pool: pool.clone(),
        language: None,
        planned: vec![PlannedCall {
            name: "set_up_website_monitoring".to_string(),
            arguments: obj(json!({ "address": "https://planned.example.com" })),
        }],
        billing_enabled: false,
        products: None,
        public_origin: Some("https://status.example.com".to_string()),
        plan_limits: PlanLimits::default(),
        is_outside_chat: false,
        enterprise_features: None,
        page: None,
        project_llm: None,
        records_seen: None,
    };

    // PublishStatusPage refusals: short name, no monitors found
    assert!(pub_action
        .check(&obj(json!({ "name": "A", "monitors": ["API"] })), &ctx)
        .await
        .is_some());
    assert!(pub_action
        .check(
            &obj(json!({ "name": "Status", "monitors": ["Missing"] })),
            &ctx
        )
        .await
        .is_some());
    assert!(pub_action
        .execute(&obj(json!({ "name": "A", "monitors": ["API"] })), &ctx)
        .await
        .is_err());
    assert!(pub_action
        .execute(
            &obj(json!({ "name": "Status", "monitors": ["Missing"] })),
            &ctx
        )
        .await
        .is_err());

    // Prepare with default project name, existing + planned + missing monitors
    let prep = pub_action
        .prepare(
            obj(json!({ "monitors": ["API", "https://planned.example.com", "Ghost"] })),
            &ctx,
        )
        .await;
    assert!(prep.words.title.is_some());
    assert!(pub_action.check(&prep.arguments, &ctx).await.is_none());

    // Execute PublishStatusPage -> creates StatusPage + StatusPageResource for API (with Ghost not_found)
    let published = pub_action
        .execute(&prep.arguments, &ctx)
        .await
        .map_err(|e| format!("publish: {e:?}"))?;
    assert_eq!(published.row_count, 1);
    assert!(published.text_for_llm.contains("status.example.com"));
    assert!(published.text_for_llm.contains("Not found"));
    assert!(published.card.is_some());

    let page_name = prep
        .arguments
        .get("name")
        .and_then(Value::as_str)
        .ok_or("missing prepared name")?
        .to_string();
    let page_id = published
        .citation_target
        .as_ref()
        .and_then(|t| t.pointer("/params/statusPageId"))
        .and_then(Value::as_str)
        .ok_or("missing statusPageId")?
        .to_string();

    // AddMonitorsToStatusPage refusals: missing page, missing monitors
    assert!(add_action
        .check(
            &obj(json!({ "statusPage": "Nope", "monitors": ["Web"] })),
            &ctx
        )
        .await
        .is_some());
    assert!(add_action
        .check(&obj(json!({ "statusPage": "", "monitors": ["Web"] })), &ctx)
        .await
        .is_some());
    assert!(add_action
        .check(
            &obj(json!({ "statusPage": page_name, "monitors": ["Ghost"] })),
            &ctx
        )
        .await
        .is_some());
    assert!(add_action
        .execute(
            &obj(json!({ "statusPage": "Nope", "monitors": ["Web"] })),
            &ctx
        )
        .await
        .is_err());
    assert!(add_action
        .execute(
            &obj(json!({ "statusPage": page_name, "monitors": ["Ghost"] })),
            &ctx
        )
        .await
        .is_err());

    // Seed one StatusPageResource row so both already_shown and failed-add paths are covered
    sqlx::query(
        r#"INSERT INTO "StatusPageResource"
             ("_id", "version", "projectId", "statusPageId", "monitorId", "displayName", "order")
           VALUES ($1, 1, $2, $3, $4, 'API', 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(Uuid::parse_str(&page_id)?)
    .bind(mon1)
    .execute(&ctx.pool)
    .await?;

    // Prepare with existing already-shown ("API"), new ("Web"), planned, and missing ("Ghost")
    let add_prep = add_action
        .prepare(
            obj(json!({
                "statusPage": page_name,
                "monitors": ["API", "Web", "https://planned.example.com", "Ghost"]
            })),
            &ctx,
        )
        .await;
    assert!(add_prep.words.title.is_some());
    assert!(add_action.check(&add_prep.arguments, &ctx).await.is_none());

    // Execute by statusPageId (API already shown, Web fails order constraint -> covers both alreadyShown & notAdded!)
    let added = add_action
        .execute(&add_prep.arguments, &ctx)
        .await
        .map_err(|e| format!("add monitors: {e:?}"))?;
    assert!(added.text_for_llm.contains("already showed"));
    assert!(added.text_for_llm.contains("Not found"));

    // Execute again by statusPage UUID string (API already shown -> Nothing was added)
    let already_only = add_action
        .execute(
            &obj(json!({ "statusPage": page_id, "monitors": ["API"] })),
            &ctx,
        )
        .await
        .map_err(|e| format!("add already: {e:?}"))?;
    assert!(already_only.text_for_llm.contains("Nothing was added"));
    // What there is none of is left out, not told as empty.
    let row = format!("\n- id={page_id} | name={page_name} | alreadyShown=\"API\"");
    assert!(
        already_only.text_for_llm.ends_with(&row),
        "{}",
        already_only.text_for_llm
    );

    // Long project name + " Status" and long explicit name both clip to StatusPage.name varchar(100).
    let long_project = "Acme Global Platform ".repeat(5);
    let long_project_100: String = long_project.chars().take(98).collect();
    sqlx::query(r#"UPDATE "Project" SET "name" = $2 WHERE "_id" = $1"#)
        .bind(project_id)
        .bind(&long_project_100)
        .execute(&ctx.pool)
        .await?;
    let default_long_prep = pub_action
        .prepare(obj(json!({ "monitors": ["API"] })), &ctx)
        .await;
    let default_long_name = default_long_prep
        .arguments
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    assert!(
        default_long_name.encode_utf16().count() <= 100 && default_long_name.ends_with(" Status"),
        "unexpected clipped default status page name: {default_long_name}"
    );
    assert!(pub_action
        .check(&default_long_prep.arguments, &ctx)
        .await
        .is_none());
    let default_long_exec = pub_action
        .execute(&default_long_prep.arguments, &ctx)
        .await
        .map_err(|e| format!("long default status page execute: {e:?}"))?;
    assert_eq!(default_long_exec.row_count, 1);

    let explicit_long_exec = pub_action
        .execute(
            &obj(json!({ "name": "S".repeat(130), "monitors": ["API"] })),
            &ctx,
        )
        .await
        .map_err(|e| format!("long explicit status page execute: {e:?}"))?;
    assert_eq!(explicit_long_exec.row_count, 1);
    assert_eq!(
        explicit_long_exec
            .card
            .as_ref()
            .map(|card| card.heading.as_str())
            .unwrap_or_default()
            .encode_utf16()
            .count(),
        100
    );
    Ok(())
}
