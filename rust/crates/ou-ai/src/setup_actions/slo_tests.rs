use std::sync::Arc;

use ou_db_pg::on_call_run_feed::OnCallRunFeedRelay;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::{read_names, resolve_sli_type, SetUpSlo, SliType, SET_UP_SLO};
use crate::setup_actions::plan_limits::PlanLimits;
use crate::setup_actions::{PlannedCall, SetupAction, SetupActionContext};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn obj(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

#[test]
fn slo_helpers_cover_sli_types_and_read_names_dedup() {
    assert_eq!(SliType::MonitorUptime.as_str(), "Monitor Uptime");
    assert_eq!(SliType::RequestSuccess.as_str(), "Request Success");
    assert_eq!(SliType::RequestLatency.as_str(), "Request Latency");

    assert_eq!(
        resolve_sli_type(&obj(json!({ "sliType": "monitor_uptime" }))),
        Some(SliType::MonitorUptime)
    );
    assert_eq!(
        resolve_sli_type(&obj(json!({ "sliType": "request success" }))),
        Some(SliType::RequestSuccess)
    );
    assert_eq!(
        resolve_sli_type(&obj(json!({ "sliType": "request_latency" }))),
        Some(SliType::RequestLatency)
    );
    assert_eq!(resolve_sli_type(&obj(json!({ "sliType": "bad" }))), None);
    assert_eq!(
        resolve_sli_type(&obj(json!({ "latencyThresholdMs": 250 }))),
        Some(SliType::RequestLatency)
    );
    assert_eq!(
        resolve_sli_type(&obj(json!({ "services": ["api"] }))),
        Some(SliType::RequestSuccess)
    );
    assert_eq!(resolve_sli_type(&Map::new()), Some(SliType::MonitorUptime));

    let names = read_names(
        &obj(json!({ "monitors": ["API", "api", "", 42, "Web"] })),
        "monitors",
    );
    assert_eq!(names, vec!["API", "Web"]);

    let action = SetUpSlo;
    assert_eq!(action.name(), SET_UP_SLO);
    assert!(!action.description().is_empty());
    assert!(action.input_schema().is_object());
    assert!(!action.required_permission_groups(&Map::new()).is_empty());
    assert_eq!(action.products(), &[ProductKey::Slos]);
    assert!(action.plan_order() < u32::MAX);
    let _ = action.title(&Map::new());
    let _ = action.title(&obj(json!({ "name": "Checkout SLO" })));
}

#[tokio::test]
async fn set_up_slo_covers_refusals_planned_monitors_prepare_and_execute() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let status_id = Uuid::new_v4();
    let monitor_id = Uuid::new_v4();
    let service_id = Uuid::new_v4();
    let suffix = project_id.simple().to_string();

    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "slug", "name")
           VALUES ($1, 1, $2, $3, 'Slo User')"#,
    )
    .bind(user_id)
    .bind(format!("slo-{suffix}@example.com"))
    .bind(format!("slo-{suffix}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'Slo Proj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("slo-proj-{suffix}"))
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
           VALUES ($1, 1, $2, 'api.example.com', $3, 'Website', $4)"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .bind(format!("mon-{suffix}"))
    .bind(status_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Payments', $3)"#,
    )
    .bind(service_id)
    .bind(project_id)
    .bind(format!("pay-{suffix}"))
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
        pool,
        language: None,
        planned: vec![
            PlannedCall {
                name: "set_up_website_monitoring".to_string(),
                arguments: obj(json!({ "address": "https://planned.example.com" })),
            },
            PlannedCall {
                name: "set_up_monitor".to_string(),
                arguments: obj(json!({ "name": "Edge Ping" })),
            },
        ],
        billing_enabled: false,
        products: None,
        public_origin: None,
        plan_limits: PlanLimits::default(),
        is_outside_chat: false,
        run_feed: OnCallRunFeedRelay::default(),
        code_tasks: None,
        enterprise_features: None,
    };

    let action = SetUpSlo;

    // Refusal paths
    for bad in [
        json!({ "sliType": "bogus" }),
        json!({ "targetPercentage": 0 }),
        json!({ "targetPercentage": 105 }),
        json!({ "windowDays": 0 }),
        json!({ "windowDays": 1.5 }),
        json!({ "sliType": "request_latency", "services": ["Payments"] }),
        json!({ "sliType": "monitor_uptime" }),
        json!({ "sliType": "monitor_uptime", "monitors": ["DoesNotExist"] }),
        json!({ "sliType": "request_success" }),
        json!({ "sliType": "request_success", "services": ["NoSuchSvc"] }),
    ] {
        assert!(
            action.check(&obj(bad.clone()), &ctx).await.is_some(),
            "{bad}"
        );
        let prep = action.prepare(obj(bad), &ctx).await;
        assert!(prep.words.title.is_none());
    }

    // Planned monitor passes check & prepare, fails execute (since it wasn't created yet)
    let planned_args = obj(json!({
        "sliType": "monitor_uptime",
        "monitors": ["https://planned.example.com", "Edge Ping"]
    }));
    assert!(action.check(&planned_args, &ctx).await.is_none());
    let prep_planned = action.prepare(planned_args.clone(), &ctx).await;
    assert!(prep_planned.words.title.is_some());
    assert!(action.execute(&planned_args, &ctx).await.is_err());

    // Valid execute for MonitorUptime, RequestSuccess, RequestLatency
    for good in [
        json!({ "sliType": "monitor_uptime", "monitors": ["https://api.example.com"], "description": "Uptime" }),
        json!({ "sliType": "request_success", "services": ["Payments"], "targetPercentage": 99.5, "windowDays": 14 }),
        json!({ "sliType": "request_latency", "services": ["Payments"], "latencyThresholdMs": 250 }),
    ] {
        let args = obj(good.clone());
        assert!(action.check(&args, &ctx).await.is_none(), "{good}");
        let prep = action.prepare(args, &ctx).await;
        assert!(prep.words.title.is_some(), "{good}");
        let res = action
            .execute(&prep.arguments, &ctx)
            .await
            .map_err(|e| format!("execute {good}: {e:?}"))?;
        assert_eq!(res.row_count, 1);
        assert!(res.card.is_some());
    }
    Ok(())
}
