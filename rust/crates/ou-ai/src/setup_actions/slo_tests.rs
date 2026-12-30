use std::sync::Arc;

use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::{
    fit_slo_name, read_names, resolve_sli_type, SetUpSlo, SliType, MAX_SLO_NAME_LENGTH, SET_UP_SLO,
};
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
        conversation: None,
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
        enterprise_features: None,
        page: None,
        project_llm: None,
        records_seen: None,
    };

    let action = SetUpSlo;

    // Refusal paths
    for bad in [
        json!({ "sliType": "bogus" }),
        json!({ "targetPercentage": 0 }),
        json!({ "targetPercentage": 99.9991 }),
        json!({ "targetPercentage": 100 }),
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

#[test]
fn fit_slo_name_keeps_explicit_and_generated_names_within_column_width() {
    assert_eq!(
        fit_slo_name(None, "Payments", "Availability SLO"),
        "Payments Availability SLO"
    );
    assert_eq!(
        fit_slo_name(Some("Checkout SLO"), "Payments", "Availability SLO"),
        "Checkout SLO"
    );

    let long_subject = "a".repeat(95);
    let generated = fit_slo_name(None, &long_subject, "Availability SLO");
    assert_eq!(generated.chars().count(), MAX_SLO_NAME_LENGTH);
    assert!(generated.ends_with(" Availability SLO"));

    let multibyte_subject = "é".repeat(95);
    let generated_utf8 = fit_slo_name(None, &multibyte_subject, "Request Success SLO");
    assert_eq!(generated_utf8.chars().count(), MAX_SLO_NAME_LENGTH);
    assert!(generated_utf8.ends_with(" Request Success SLO"));

    let long_explicit = "x".repeat(130);
    let explicit = fit_slo_name(Some(&long_explicit), "Payments", "Latency SLO");
    assert_eq!(explicit.chars().count(), MAX_SLO_NAME_LENGTH);
}

#[tokio::test]
async fn set_up_slo_refuses_100_percent_and_fits_long_names_for_postgres() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let status_id = Uuid::new_v4();
    let monitor_id = Uuid::new_v4();
    let suffix = project_id.simple().to_string();
    let long_monitor = format!("production-global-edge-gateway-{}", "m".repeat(64));
    assert_eq!(long_monitor.chars().count(), 95);

    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "slug", "name")
           VALUES ($1, 1, $2, $3, 'Slo Limit User')"#,
    )
    .bind(user_id)
    .bind(format!("slo-limit-{suffix}@example.com"))
    .bind(format!("slo-limit-{suffix}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'Slo Limit Proj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("slo-limit-proj-{suffix}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "isOperationalState", "priority")
           VALUES ($1, 1, $2, 'Op', $3, '#00ff00', true, 1)"#,
    )
    .bind(status_id)
    .bind(project_id)
    .bind(format!("op-limit-{suffix}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
           VALUES ($1, 1, $2, $3, $4, 'Website', $5)"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .bind(&long_monitor)
    .bind(format!("mon-limit-{suffix}"))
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
        pool,
        language: None,
        planned: Vec::new(),
        billing_enabled: false,
        products: None,
        public_origin: None,
        plan_limits: PlanLimits::default(),
        is_outside_chat: false,
        enterprise_features: None,
        page: None,
        project_llm: None,
        records_seen: None,
    };

    let action = SetUpSlo;
    let refusal = action
        .check(
            &obj(json!({
                "sliType": "monitor_uptime",
                "monitors": [long_monitor],
                "targetPercentage": 100
            })),
            &ctx,
        )
        .await;
    let refusal = refusal.ok_or("100% target should be refused")?;
    assert!(
        refusal.told_model.contains("99.999"),
        "{}",
        refusal.told_model
    );

    // Generated name from a 95-char monitor fits within varchar(100) and succeeds in PostgreSQL.
    let generated_args = obj(json!({
        "sliType": "monitor_uptime",
        "monitors": [long_monitor],
        "targetPercentage": 99.999
    }));
    assert!(action.check(&generated_args, &ctx).await.is_none());
    let prep = action.prepare(generated_args, &ctx).await;
    let proposed_name = prep
        .arguments
        .get("name")
        .and_then(Value::as_str)
        .ok_or("prepared name")?;
    assert!(proposed_name.chars().count() <= MAX_SLO_NAME_LENGTH);
    assert!(proposed_name.ends_with(" Availability SLO"));
    let created = action
        .execute(&prep.arguments, &ctx)
        .await
        .map_err(|e| format!("execute generated long name: {e:?}"))?;
    assert_eq!(created.row_count, 1);

    // Explicit >100-char name and >500-char description are clipped to fit PostgreSQL.
    let explicit_args = obj(json!({
        "sliType": "monitor_uptime",
        "monitors": [long_monitor],
        "name": format!("Custom {}", "z".repeat(120)),
        "description": "d".repeat(600),
        "targetPercentage": 99.9
    }));
    assert!(action.check(&explicit_args, &ctx).await.is_none());
    let prep = action.prepare(explicit_args, &ctx).await;
    let explicit_name = prep
        .arguments
        .get("name")
        .and_then(Value::as_str)
        .ok_or("prepared explicit name")?;
    assert_eq!(explicit_name.chars().count(), MAX_SLO_NAME_LENGTH);
    let created = action
        .execute(&prep.arguments, &ctx)
        .await
        .map_err(|e| format!("execute explicit long name: {e:?}"))?;
    assert_eq!(created.row_count, 1);
    Ok(())
}
