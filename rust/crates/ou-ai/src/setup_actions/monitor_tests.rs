use std::sync::Arc;

use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{
    InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission, UserType,
};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::{default_monitor_name, describe_plan, SetUpMonitor, SetupMonitorKind, SET_UP_MONITOR};
use crate::setup_actions::monitor_records::{HostDestination, MetricOperator, StepTarget};
use crate::setup_actions::plan_limits::PlanLimits;
use crate::setup_actions::{SetupAction, SetupActionContext};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn obj(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

#[test]
fn monitor_metadata_and_describe_plan_cover_all_five_kinds() {
    let action = SetUpMonitor;
    assert_eq!(action.name(), SET_UP_MONITOR);
    assert!(!action.description().is_empty());
    assert!(action.input_schema().is_object());
    assert!(!action.required_permission_groups(&Map::new()).is_empty());
    assert_eq!(action.products(), &[ProductKey::Monitors]);
    assert!(action.plan_order() < u32::MAX);

    for kind in SetupMonitorKind::ALL {
        assert!(!kind.word().is_empty());
        assert!(!kind.label().is_empty());
        assert!(!kind.monitor_type().is_empty());
        let _ = default_monitor_name(kind, &Map::new(), "target");
    }

    let mk = |kind, target| super::MonitorPlan {
        kind,
        monitor_name: "m".to_string(),
        check_every_minutes: 5,
        target_display: "t".to_string(),
        target,
        open_incident: false,
    };
    assert!(!describe_plan(&mk(
        SetupMonitorKind::Ping,
        StepTarget::Ping {
            host: HostDestination::Ip("1.1.1.1".to_string())
        }
    ))
    .is_empty());
    assert!(!describe_plan(&mk(
        SetupMonitorKind::Metric,
        StepTarget::Metric {
            metric_name: "cpu".to_string(),
            threshold: Some(90.0),
            operator: MetricOperator::GreaterThan,
            service_id: None
        }
    ))
    .is_empty());
    assert!(!describe_plan(&mk(
        SetupMonitorKind::Log,
        StepTarget::Log {
            severities: vec!["Error"],
            contains: None,
            count_threshold: 0,
            service_id: None,
            last_seconds: 300
        }
    ))
    .is_empty());
}

#[tokio::test]
async fn set_up_monitor_covers_refusals_prepare_check_and_execute_for_all_kinds() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let service_id = Uuid::new_v4();
    let suffix = project_id.simple().to_string();

    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "slug", "name")
           VALUES ($1, 1, $2, $3, 'Mon User')"#,
    )
    .bind(user_id)
    .bind(format!("mon-{suffix}@example.com"))
    .bind(format!("mon-{suffix}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'Mon Proj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("mon-proj-{suffix}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Checkout', $3)"#,
    )
    .bind(service_id)
    .bind(project_id)
    .bind(format!("checkout-{suffix}"))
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

    let action = SetUpMonitor;

    // Missing seeds refusal on valid ping
    let no_seeds = action
        .check(&obj(json!({ "kind": "ping", "address": "1.1.1.1" })), &ctx)
        .await;
    assert!(no_seeds.is_some());

    // Seed MonitorStatus (operational + offline), IncidentSeverity, AlertSeverity
    sqlx::query(
        r#"INSERT INTO "MonitorStatus"
             ("_id", "version", "projectId", "name", "slug", "color", "isOperationalState", "isOfflineState", "priority")
           VALUES
             ($1, 1, $3, 'Operational', $4, '#00ff00', true, false, 1),
             ($2, 1, $3, 'Offline', $5, '#ff0000', false, true, 2)"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(format!("op-{suffix}"))
    .bind(format!("off-{suffix}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Critical', $3, '#ff0000', 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(format!("inc-sev-{suffix}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Critical', $3, '#ff0000', 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(format!("alt-sev-{suffix}"))
    .execute(&pool)
    .await?;

    // Every refusal path
    for bad in [
        json!({ "kind": "bogus" }),
        json!({ "kind": "ssl", "address": "" }),
        json!({ "kind": "port", "address": "" }),
        json!({ "kind": "port", "address": "db.internal", "port": 99999 }),
        json!({ "kind": "ping", "address": "bad host name" }),
        json!({ "kind": "metric" }),
        json!({ "kind": "metric", "metricName": "cpu", "threshold": "Infinity" }),
        json!({ "kind": "metric", "metricName": "cpu", "service": "NoSuchService" }),
        json!({ "kind": "log", "logSeverity": "BogusLevel" }),
    ] {
        let refused = action.check(&obj(bad.clone()), &ctx).await;
        assert!(refused.is_some(), "expected refusal for {bad}");
        let prep = action.prepare(obj(bad.clone()), &ctx).await;
        assert!(prep.words.title.is_none());
        assert!(action.execute(&obj(bad), &ctx).await.is_err());
    }

    // Valid prepare + check + execute for all 5 monitor kinds
    let cases = [
        json!({ "kind": "ssl", "address": "http://example.com", "warningDays": 21 }),
        json!({ "kind": "port", "address": "db.internal", "port": 5432, "checkEveryMinutes": 10 }),
        json!({ "kind": "ping", "address": "1.1.1.1" }),
        json!({ "kind": "metric", "metricName": "http.errors", "threshold": 5, "service": "checkout" }),
        json!({ "kind": "log", "logSeverity": "Error", "logContains": "timeout", "threshold": 3, "service": "Checkout", "openIncident": true }),
        json!({ "kind": "log" }),
    ];
    for case in cases {
        let args = obj(case.clone());
        assert!(action.check(&args, &ctx).await.is_none(), "case {case}");
        let prep = action.prepare(args.clone(), &ctx).await;
        assert!(prep.words.title.is_some(), "prepare {case}");
        let exec = action
            .execute(&prep.arguments, &ctx)
            .await
            .map_err(|e| format!("execute {case}: {e:?}"))?;
        assert_eq!(exec.row_count, 1);
        assert!(exec.card.is_some());
    }

    // Long metric name and long explicit name clip to Monitor.name varchar(100), and creating a
    // second monitor with the same 100-char name in a unique-name project numbers within 100 chars.
    // Unique-name enforcement applies to non-root callers (`!props.is_root`), matching production.
    sqlx::query(r#"UPDATE "Project" SET "requireUniqueNames" = TRUE WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    let mut member_props = InteractionProps {
        user_type: UserType::User,
        tenant_id: Some(project_id.to_string()),
        user_id: Some(user_id.to_string()),
        ..InteractionProps::default()
    };
    member_props.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    let unique_ctx = SetupActionContext {
        props: member_props,
        ..ctx
    };
    let long_metric = format!("k8s.container.cpu.{}", "throttled_".repeat(12));
    let long_metric_args = obj(json!({
        "kind": "metric",
        "metricName": long_metric,
        "threshold": 1
    }));
    let long_metric_prep = action.prepare(long_metric_args, &unique_ctx).await;
    let long_metric_exec = action
        .execute(&long_metric_prep.arguments, &unique_ctx)
        .await
        .map_err(|e| format!("long metric execute: {e:?}"))?;
    assert_eq!(long_metric_exec.row_count, 1);
    let long_metric_name = long_metric_exec
        .card
        .as_ref()
        .map(|card| card.heading.as_str())
        .unwrap_or_default();
    assert!(
        long_metric_name.encode_utf16().count() <= 100
            && long_metric_name.ends_with(" Metric Monitor"),
        "unexpected clipped metric monitor name: {long_metric_name}"
    );

    let long_explicit = "m".repeat(125);
    let explicit_args = obj(json!({
        "kind": "ping",
        "address": "1.1.1.1",
        "name": long_explicit
    }));
    let explicit_prep = action.prepare(explicit_args, &unique_ctx).await;
    let first_exec = action
        .execute(&explicit_prep.arguments, &unique_ctx)
        .await
        .map_err(|e| format!("long explicit execute #1: {e:?}"))?;
    let first_name = first_exec
        .card
        .as_ref()
        .map(|card| card.heading.as_str())
        .unwrap_or_default();
    assert_eq!(first_name.encode_utf16().count(), 100);

    let second_exec = action
        .execute(&explicit_prep.arguments, &unique_ctx)
        .await
        .map_err(|e| format!("long explicit execute #2: {e:?}"))?;
    let second_name = second_exec
        .card
        .as_ref()
        .map(|card| card.heading.as_str())
        .unwrap_or_default();
    assert!(
        second_name.encode_utf16().count() <= 100 && second_name.ends_with(" 2"),
        "unexpected numbered monitor name: {second_name}"
    );
    Ok(())
}
