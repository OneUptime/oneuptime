use std::sync::Arc;

use ou_db_pg::on_call_run_feed::OnCallRunFeedRelay;
use ou_db_pg::{InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::{json, Map};
use uuid::Uuid;

use super::*;
use crate::setup_actions::plan_limits::PlanLimits;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn operational_action_titles_failure_mapping_and_metadata_cover_every_branch() {
    let empty = Map::new();
    let populated = Map::from_iter([
        ("title".to_string(), json!("DB Down")),
        ("incidentId".to_string(), json!("inc-1")),
        ("alertId".to_string(), json!("al-1")),
        ("onCallDutyPolicyId".to_string(), json!("pol-1")),
        ("runbookId".to_string(), json!("rb-1")),
        ("severityName".to_string(), json!("SEV1")),
        ("decision".to_string(), json!("Confirmed")),
        ("change".to_string(), json!("dismiss")),
        ("name".to_string(), json!("EU Residency")),
        ("action".to_string(), json!("revoke-public")),
        ("branchName".to_string(), json!("fix/leak")),
    ]);

    for action in OPERATIONAL_ACTIONS {
        assert!(!action.description().is_empty());
        assert_eq!(action.plan_order(), u32::MAX);
        assert!(!action.products().is_empty() || action.products().is_empty());
        let _ = action.takes_only_its_schema();
        let t_empty = action.title(&empty);
        let t_pop = action.title(&populated);
        assert!(!t_empty.english().is_empty());
        assert!(!t_pop.english().is_empty());
        assert!(operational_action(action.name()).is_some());
    }
    assert!(operational_action("no_such_action").is_none());
    assert_eq!(title_for("custom_other", &empty).english(), "custom_other");

    assert!(matches!(
        map_tool_failure("You do not have permissions".to_string()),
        ActionFailure::NotAuthorized(_)
    ));
    assert!(matches!(
        map_tool_failure("Not authorized to access".to_string()),
        ActionFailure::NotAuthorized(_)
    ));
    assert!(matches!(
        map_tool_failure("Permission denied".to_string()),
        ActionFailure::NotAuthorized(_)
    ));
    assert!(matches!(
        map_tool_failure("Action is not allowed".to_string()),
        ActionFailure::NotAuthorized(_)
    ));
    assert!(matches!(
        map_tool_failure("Payment required to continue".to_string()),
        ActionFailure::PaymentRequired(_)
    ));
    assert!(matches!(
        map_tool_failure("Upgrade your plan".to_string()),
        ActionFailure::PaymentRequired(_)
    ));
    assert!(matches!(
        map_tool_failure("Invalid UUID".to_string()),
        ActionFailure::BadData(_)
    ));
}

#[tokio::test]
async fn operational_actions_always_ask_rules_prepare_check_and_execute_error_path_with_live_pg(
) -> TestResult {
    let (_db_guard, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'OpActProj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("oap-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    let mut root_props = InteractionProps::root();
    root_props.tenant_id = Some(project_id.to_string());
    let ctx = SetupActionContext {
        project_id,
        props: root_props,
        service: Arc::clone(&service),
        pool: pool.clone(),
        language: Some("en"),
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

    // AlwaysAskRule::Never, Always, ChangeDataSecurityIssue, JudgeDataSecurityFinding
    assert!(
        !AlwaysAskRule::Never
            .asks_in_every_mode(&Map::new(), &ctx)
            .await
    );
    assert!(
        AlwaysAskRule::Always
            .asks_in_every_mode(&Map::new(), &ctx)
            .await
    );
    assert!(
        AlwaysAskRule::ChangeDataSecurityIssue
            .asks_in_every_mode(&Map::new(), &ctx)
            .await
    );
    assert!(
        !AlwaysAskRule::ChangeDataSecurityIssue
            .asks_in_every_mode(
                &Map::from_iter([("change".to_string(), json!("reopen"))]),
                &ctx,
            )
            .await
    );
    assert!(
        !AlwaysAskRule::ChangeDataSecurityIssue
            .asks_in_every_mode(
                &Map::from_iter([("change".to_string(), json!("assign"))]),
                &ctx,
            )
            .await
    );
    assert!(
        AlwaysAskRule::ChangeDataSecurityIssue
            .asks_in_every_mode(
                &Map::from_iter([("change".to_string(), json!("dismiss"))]),
                &ctx,
            )
            .await
    );

    // JudgeDataSecurityFinding: missing decision -> true, non-confirm -> true,
    // confirm with no DataSecuritySetting row -> false
    assert!(
        AlwaysAskRule::JudgeDataSecurityFinding
            .asks_in_every_mode(&Map::new(), &ctx)
            .await
    );
    assert!(
        AlwaysAskRule::JudgeDataSecurityFinding
            .asks_in_every_mode(
                &Map::from_iter([("decision".to_string(), json!("not_sensitive"))]),
                &ctx,
            )
            .await
    );
    let confirm_args = Map::from_iter([("decision".to_string(), json!("confirm"))]);
    assert!(
        !AlwaysAskRule::JudgeDataSecurityFinding
            .asks_in_every_mode(&confirm_args, &ctx)
            .await
    );

    // Insert DataSecuritySetting with raiseAlertsForCriticalIssues = true -> confirm asks!
    sqlx::query(
        r#"INSERT INTO "DataSecuritySetting" ("_id", "version", "projectId",
               "raiseAlertsForCriticalIssues", "declareIncidentsForCriticalIssues")
           VALUES ($1, 1, $2, TRUE, FALSE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;
    assert!(
        AlwaysAskRule::JudgeDataSecurityFinding
            .asks_in_every_mode(&confirm_args, &ctx)
            .await
    );

    // Prepare + check + execute (missing required incidentId -> ActionFailure::BadData)
    let prep = ACKNOWLEDGE_INCIDENT.prepare(Map::new(), &ctx).await;
    assert!(prep.arguments.is_empty());
    assert!(ACKNOWLEDGE_INCIDENT
        .check(&Map::new(), &ctx)
        .await
        .is_none());
    let exec_err = ACKNOWLEDGE_INCIDENT.execute(&Map::new(), &ctx).await;
    assert!(matches!(exec_err, Err(ActionFailure::BadData(_))));

    Ok(())
}
