use std::sync::Arc;

use ou_db_pg::{
    InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission, UserType,
};
use serde_json::{json, Map};
use uuid::Uuid;

use super::*;
use crate::setup_actions::plan_limits::PlanLimits;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn owner_props(project_id: Uuid, user_id: Uuid) -> InteractionProps {
    let mut props = InteractionProps {
        user_type: UserType::User,
        tenant_id: Some(project_id.to_string()),
        user_id: Some(user_id.to_string()),
        ..InteractionProps::default()
    };
    props.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

#[test]
fn pure_health_fix_helpers_cover_channels_rules_titles_and_permissions() {
    let action = ApplySetupHealthFix;
    assert_eq!(action.name(), APPLY_SETUP_HEALTH_FIX);
    assert!(!action.description().is_empty());
    assert!(action.products().is_empty());
    assert_eq!(action.plan_order(), PLAN_ORDER);
    assert_eq!(action.input_schema()["type"], "object");

    for ch in ["sms", "call", "whatsapp", "telegram"] {
        let args = Map::from_iter([
            ("fix".to_string(), json!("turn_on_channel")),
            ("channel".to_string(), json!(ch)),
        ]);
        assert!(!action.title(&args).english().is_empty());
        assert_eq!(action.required_permission_groups(&args).len(), 1);
    }
    for (target, expected_groups) in [("incident", 1), ("alert", 1), ("both", 2)] {
        let args = Map::from_iter([
            ("fix".to_string(), json!("create_on_call_rule")),
            ("policy".to_string(), json!("Primary")),
            ("target".to_string(), json!(target)),
        ]);
        assert!(action.title(&args).english().contains("Primary"));
        assert_eq!(
            action.required_permission_groups(&args).len(),
            expected_groups
        );
    }
    assert_eq!(action.title(&Map::new()).english(), APPLY_UNNAMED_TITLE);

    // rule_already_covers_policy edge cases
    let pol = Uuid::new_v4().to_string();
    let mon = Uuid::new_v4().to_string();
    let disabled = serde_json::from_value(json!({
        "isEnabled": false,
        "onCallDutyPolicies": [{"_id": pol}]
    }))
    .unwrap_or_default();
    assert!(!rule_already_covers_policy(&disabled, &pol, &[]));

    let extra_filter = serde_json::from_value(json!({
        "isEnabled": true,
        "onCallDutyPolicies": [{"_id": pol}],
        "incidentSeverities": [{"_id": Uuid::new_v4().to_string()}]
    }))
    .unwrap_or_default();
    assert!(!rule_already_covers_policy(&extra_filter, &pol, &[]));

    let catch_all = serde_json::from_value(json!({
        "isEnabled": true,
        "onCallDutyPolicies": [{"_id": pol}],
        "monitors": []
    }))
    .unwrap_or_default();
    assert!(rule_already_covers_policy(&catch_all, &pol, &[]));
    assert!(rule_already_covers_policy(
        &catch_all,
        &pol,
        std::slice::from_ref(&mon)
    ));

    let scoped = serde_json::from_value(json!({
        "isEnabled": true,
        "onCallDutyPolicies": [{"_id": pol}],
        "monitors": [{"_id": mon}]
    }))
    .unwrap_or_default();
    assert!(!rule_already_covers_policy(&scoped, &pol, &[]));
    assert!(rule_already_covers_policy(&scoped, &pol, &[mon]));

    // catch_all_rule_name empty & long policy truncation
    let tr = ServerTranslator::plain(to_supported_language("en"));
    assert!(!catch_all_rule_name(tr, "Page {{policy}}", "").is_empty());
    let long = catch_all_rule_name(tr, "Page {{policy}}", &"LongPolicyName ".repeat(20));
    assert!(long.chars().count() <= RULE_NAME_MAX_LENGTH);
}

#[tokio::test]
async fn apply_setup_health_fix_covers_turn_on_channel_and_create_on_call_rules_with_live_pg(
) -> TestResult {
    let (_db_guard, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let policy_id = Uuid::new_v4();
    let monitor_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableSmsNotifications")
           VALUES ($1, 1, 'HealthFixProj', $2, FALSE)"#,
    )
    .bind(project_id)
    .bind(format!("hfp-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
           VALUES ($1, 1, 'Admin', $2, $3)"#,
    )
    .bind(user_id)
    .bind(format!("adm-{}@example.com", user_id.simple()))
    .bind(format!("adm-{}", user_id.simple()))
    .execute(&pool)
    .await?;

    let ctx = SetupActionContext {
        project_id,
        conversation: None,
        props: owner_props(project_id, user_id),
        service: Arc::clone(&service),
        pool: pool.clone(),
        language: Some("en"),
        planned: Vec::new(),
        billing_enabled: false,
        products: None,
        public_origin: Some("https://oneuptime.example".to_string()),
        plan_limits: PlanLimits::default(),
        is_outside_chat: false,
        enterprise_features: None,
        page: None,
        project_llm: None,
        records_seen: None,
    };
    let action = ApplySetupHealthFix;

    // 1. Invalid fix / invalid channel refusals
    assert!(action.check(&Map::new(), &ctx).await.is_some());
    assert!(action
        .check(
            &Map::from_iter([
                ("fix".to_string(), json!("turn_on_channel")),
                ("channel".to_string(), json!("pigeon")),
            ]),
            &ctx,
        )
        .await
        .is_some());

    // 2. turn_on_channel: prepare -> check None -> execute enables SMS -> second check refuses already on!
    let sms_args = Map::from_iter([
        ("fix".to_string(), json!("turn_on_channel")),
        ("channel".to_string(), json!("sms")),
    ]);
    let prep = action.prepare(sms_args.clone(), &ctx).await;
    assert!(prep.words.title.is_some());
    assert!(action.check(&sms_args, &ctx).await.is_none());
    let enabled = action
        .execute(&sms_args, &ctx)
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert!(enabled.card.is_some());
    assert!(action.check(&sms_args, &ctx).await.is_some());

    // 3. create_on_call_rule: no policies -> refused
    let rule_args = Map::from_iter([("fix".to_string(), json!("create_on_call_rule"))]);
    assert!(action.check(&rule_args, &ctx).await.is_some());

    // Seed policy + monitor
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug", "isArchived")
           VALUES ($1, 1, $2, 'Primary On-Call', $3, FALSE)"#,
    )
    .bind(policy_id)
    .bind(project_id)
    .bind(format!("pol-{}", policy_id.simple()))
    .execute(&pool)
    .await?;
    let mon_status_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "isOperationalState", "priority")
           VALUES ($1, 1, $2, 'Operational', 'operational', '#00ff00', TRUE, 1)"#,
    )
    .bind(mon_status_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
           VALUES ($1, 1, $2, 'API Health', $3, 'Website', $4)"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .bind(format!("mon-{}", monitor_id.simple()))
    .bind(mon_status_id)
    .execute(&pool)
    .await?;

    // Wrong policy name -> refused; wrong monitor name -> refused
    assert!(action
        .check(
            &Map::from_iter([
                ("fix".to_string(), json!("create_on_call_rule")),
                ("policy".to_string(), json!("Nonexistent")),
            ]),
            &ctx,
        )
        .await
        .is_some());
    assert!(action
        .check(
            &Map::from_iter([
                ("fix".to_string(), json!("create_on_call_rule")),
                ("monitors".to_string(), json!(["NoSuchMonitor"])),
            ]),
            &ctx,
        )
        .await
        .is_some());

    // Monitor-scoped incident + alert rule: prepare -> execute -> second check refused as already covered!
    let mon_rule_args = Map::from_iter([
        ("fix".to_string(), json!("create_on_call_rule")),
        ("monitors".to_string(), json!(["API Health"])),
        ("target".to_string(), json!("both")),
    ]);
    let prep_mon = action.prepare(mon_rule_args.clone(), &ctx).await;
    assert!(prep_mon.words.title.is_some());
    assert!(action.check(&mon_rule_args, &ctx).await.is_none());
    let created = action
        .execute(&mon_rule_args, &ctx)
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert!(created.card.is_some());
    assert!(action.check(&mon_rule_args, &ctx).await.is_some());

    // Rules for everything are named in the person's language. Their names are the team's to edit:
    // they hold the policy's name as it is.
    let arabic = SetupActionContext {
        language: Some("ar"),
        ..ctx
    };
    let every_rule_args = Map::from_iter([
        ("fix".to_string(), json!("create_on_call_rule")),
        ("target".to_string(), json!("both")),
    ]);
    action
        .execute(&every_rule_args, &arabic)
        .await
        .map_err(|e| format!("{e:?}"))?;
    for (table, name) in [
        ("IncidentOnCallRule", "استدعاء Primary On-Call لكل حادثة"),
        ("AlertOnCallRule", "استدعاء Primary On-Call لكل تنبيه"),
    ] {
        let names = format!(r#"SELECT "name" FROM "{table}" WHERE "projectId" = $1"#);
        let named: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(names))
            .bind(project_id)
            .fetch_all(&pool)
            .await?;
        assert!(named.iter().any(|found| found == name), "{named:?}");
    }

    Ok(())
}
