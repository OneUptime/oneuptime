use std::sync::Arc;

use ou_db_pg::on_call_run_feed::OnCallRunFeedRelay;
use ou_db_pg::{
    DbError, InteractionProps, PgService, PgServiceConfig, PlanType, SqlxPgExecutor,
    UserPermission, UserTenantAccessPermission, UserType,
};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::*;
use crate::setup_actions::plan_limits::PlanLimits;
use crate::setup_actions::{ActionFailure, SetupAction, SetupActionContext, ToolRefusal};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn map_of(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

fn make_ctx(
    pool: sqlx::PgPool,
    service: Arc<PgService>,
    project_id: Uuid,
    user_id: Uuid,
    plan: Option<PlanType>,
    billing_enabled: bool,
) -> SetupActionContext {
    let mut props = InteractionProps {
        user_type: UserType::User,
        tenant_id: Some(project_id.to_string()),
        user_id: Some(user_id.to_string()),
        current_plan: plan,
        ..InteractionProps::default()
    };
    props.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    SetupActionContext {
        service,
        pool,
        project_id,
        props,
        language: Some("en"),
        planned: Vec::new(),
        billing_enabled,
        products: None,
        public_origin: None,
        plan_limits: PlanLimits::default(),
        is_outside_chat: false,
        run_feed: OnCallRunFeedRelay::default(),
        code_tasks: None,
        enterprise_features: None,
    }
}

#[test]
fn pure_add_to_policy_helpers_cover_titles_permissions_and_refusal_wording() {
    let action = AddToOnCallPolicy;
    assert_eq!(action.name(), ADD_TO_ON_CALL_POLICY);
    assert!(!action.description().is_empty());
    assert!(action.input_schema().is_object());
    assert_eq!(
        action.products(),
        &[ou_db_pg::server_products::ProductKey::OnCall]
    );
    assert_eq!(action.plan_order(), ADD_TO_POLICY_PLAN_ORDER);

    assert!(action
        .title(&map_of(json!({"policy": "Primary"})))
        .english()
        .contains("Primary"));
    assert!(!action.title(&Map::new()).english().is_empty());

    // Permission groups for new level (with & without previous_rule_id) and existing level (users/teams)
    let pid = Uuid::new_v4().to_string();
    let rid = Uuid::new_v4().to_string();
    let prev = Uuid::new_v4().to_string();
    let new_lvl_groups = action.required_permission_groups(&map_of(json!({
        "policyId": pid,
        "previousRuleId": prev
    })));
    assert_eq!(new_lvl_groups.len(), 2);

    let existing_both = action.required_permission_groups(&map_of(json!({
        "policyId": pid,
        "ruleId": rid,
        "userIds": [Uuid::new_v4().to_string()],
        "teamIds": [Uuid::new_v4().to_string()]
    })));
    assert_eq!(existing_both.len(), 2);

    // nobody_new_at_level & paged_there_already & is_unique_violation_of
    assert!(nobody_new_at_level(
        &map_of(json!({"alreadyPaged": ["Alice"], "notFound": ["Ghost"]})),
        "Primary",
        1
    )
    .contains("Alice"));
    assert!(
        nobody_new_at_level(&map_of(json!({"notFound": ["Ghost"]})), "Primary", 1)
            .contains("Ghost")
    );
    assert!(nobody_new_at_level(&Map::new(), "Primary", 1).contains("query_teams"));
    assert_eq!(paged_there_already(&[]), "");
    assert!(paged_there_already(&["Alice".to_string()]).contains("is paged"));
    assert!(paged_there_already(&["Alice".to_string(), "Bob".to_string()]).contains("are paged"));

    assert!(is_unique_violation_of(
        &DbError::ValueTaken {
            field: None,
            message: "dup".into(),
            constraint: Some(ESCALATION_RULE_USER_INDEX.to_string()),
            key_columns: Vec::new(),
            taken_by: None,
        },
        ESCALATION_RULE_USER_INDEX
    ));
    assert!(!is_unique_violation_of(
        &DbError::BadData("x".into()),
        ESCALATION_RULE_USER_INDEX
    ));
}

#[tokio::test]
async fn add_to_on_call_policy_live_pg_covers_prepare_check_existing_level_and_new_level(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));

    let project_id = Uuid::new_v4();
    let me_id = Uuid::new_v4();
    let alice_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'OnCallProj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("oncall-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    for (uid, email, name, slug) in [
        (me_id, "me@acme.com", "Me Owner", "me-owner"),
        (alice_id, "alice@acme.com", "Alice Ops", "alice-ops"),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug") VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(uid)
        .bind(email)
        .bind(name)
        .bind(slug)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'Platform', 'platform')"#,
    )
    .bind(team_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    for uid in [me_id, alice_id] {
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
               VALUES ($1, 1, $2, $3, $4, TRUE)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(team_id)
        .bind(uid)
        .execute(&pool)
        .await?;
    }

    let action = AddToOnCallPolicy;
    let paid_ctx = make_ctx(
        pool.clone(),
        Arc::clone(&service),
        project_id,
        me_id,
        Some(PlanType::Growth),
        true,
    );
    let free_ctx = make_ctx(
        pool.clone(),
        Arc::clone(&service),
        project_id,
        me_id,
        Some(PlanType::Free),
        true,
    );

    // 1. No policies yet -> check refuses
    let no_pol = action.check(&Map::new(), &paid_ctx).await;
    assert!(no_pol.is_some_and(|r| r.told_model.contains("no on-call policy")));

    // Execute without policyId -> BadData
    assert!(matches!(
        action.execute(&Map::new(), &paid_ctx).await,
        Err(ActionFailure::BadData(_))
    ));

    // Seed Policy 1 with Level 1 escalation rule
    let policy1 = Uuid::new_v4();
    let rule1 = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug", "isArchived")
           VALUES ($1, 1, $2, 'Primary', 'primary', FALSE)"#,
    )
    .bind(policy1)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "version", "projectId", "onCallDutyPolicyId", "name", "order", "escalateAfterInMinutes")
           VALUES ($1, 1, $2, $3, 'Level 1', 1, 30)"#,
    )
    .bind(rule1)
    .bind(project_id)
    .bind(policy1)
    .execute(&pool)
    .await?;

    // 2. Level out of range (level 3 when only 1 exists) -> check refuses
    assert!(action
        .check(&map_of(json!({"policy": "Primary", "level": 3})), &paid_ctx)
        .await
        .is_some_and(|r| r.told_model.contains("has 1 escalation level")));

    // 3. Unknown policy name -> check refuses
    assert!(action
        .check(&map_of(json!({"policy": "Nonexistent"})), &paid_ctx)
        .await
        .is_some_and(|r| r.told_model.contains("is no on-call policy")));

    // 4. Prepare + check + execute adding Me, Alice, and Platform team to existing Level 1
    let prep1 = action
        .prepare(
            map_of(json!({
                "policy": "Primary",
                "alsoPage": ["Alice Ops", "Missing Person"],
                "teams": ["Platform"],
                "includeMe": true,
                "level": 1
            })),
            &paid_ctx,
        )
        .await;
    assert!(action.check(&prep1.arguments, &paid_ctx).await.is_none());
    let exec1 = action
        .execute(&prep1.arguments, &paid_ctx)
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert!(exec1.text_for_llm.contains("Primary"));
    assert!(exec1.card.is_some());

    // Re-executing same args on existing level -> Conflict (everyone already paged)
    assert!(matches!(
        action.execute(&prep1.arguments, &paid_ctx).await,
        Err(ActionFailure::Conflict(_))
    ));

    // Re-preparing with same responders marks them alreadyPaged, so check refuses!
    let prep_dup = action
        .prepare(
            map_of(json!({"policy": "Primary", "alsoPage": ["Alice Ops"], "level": 1})),
            &paid_ctx,
        )
        .await;
    assert!(action
        .check(&prep_dup.arguments, &paid_ctx)
        .await
        .is_some_and(|r| r.told_model.contains("Alice Ops")));

    // 5. Level 2 on Free plan -> ToolRefusal::Plan!
    let prep_l2 = action
        .prepare(
            map_of(json!({
                "policy": "Primary",
                "alsoPage": ["Alice Ops"],
                "level": 2,
                "afterMinutes": 10
            })),
            &free_ctx,
        )
        .await;
    let free_refusal = action.check(&prep_l2.arguments, &free_ctx).await;
    assert!(free_refusal.is_some_and(|r| r.refusal == Some(ToolRefusal::Plan)));

    // 6. Level 2 on Paid plan -> check passes, execute updates level 1 wait & creates level 2!
    assert!(action.check(&prep_l2.arguments, &paid_ctx).await.is_none());
    let exec2 = action
        .execute(&prep_l2.arguments, &paid_ctx)
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert!(exec2.text_for_llm.contains("10 minutes"));

    // Executing level 2 again -> Conflict (level 2 already exists)
    assert!(matches!(
        action.execute(&prep_l2.arguments, &paid_ctx).await,
        Err(ActionFailure::Conflict(_))
    ));

    // 7. Partial already-there + new person + new team + invited email + bad ruleId UUID in add_responders_to_existing_rule
    let bob_id = Uuid::new_v4();
    let team2_id = Uuid::new_v4();
    let invited_uid = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug")
           VALUES ($1, 1, 'bob@acme.com', 'Bob Ops', 'bob-ops'),
                  ($2, 1, 'inv@acme.com', 'Invited', 'inv-ops')"#,
    )
    .bind(bob_id)
    .bind(invited_uid)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Backend', 'backend')"#,
    )
    .bind(team2_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    for uid in [bob_id, invited_uid] {
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
               VALUES ($1, 1, $2, $3, $4, TRUE)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(team2_id)
        .bind(uid)
        .execute(&pool)
        .await?;
    }

    // Already-paged Alice + Team1 mixed with new Bob + Backend team + invited user
    let partial_addition = PreparedPolicyAddition {
        policy_id: policy1.to_string(),
        policy_name: "Primary".to_string(),
        level: 1,
        rule_id: rule1.to_string(),
        rule_name: "Level 1".to_string(),
        previous_rule_id: String::new(),
        after_minutes: 30,
        user_ids: vec![alice_id.to_string(), bob_id.to_string()],
        people: vec!["Alice Ops".to_string(), "Bob Ops".to_string()],
        team_ids: vec![team_id.to_string(), team2_id.to_string()],
        teams: vec!["Platform".to_string(), "Backend".to_string()],
        invited_emails: vec!["inv@acme.com".to_string()],
    };
    let invited_list = vec![InvitedPerson {
        email: "inv@acme.com".to_string(),
        user_id: invited_uid.to_string(),
    }];
    let all_uids = vec![
        alice_id.to_string(),
        bob_id.to_string(),
        invited_uid.to_string(),
    ];
    let applied = add_responders_to_existing_rule(
        &paid_ctx,
        &partial_addition,
        &invited_list,
        &all_uids,
        &paid_ctx.props,
    )
    .await
    .map_err(|e| format!("{e:?}"))?;
    assert!(applied.added);
    assert_eq!(applied.people, vec!["Bob Ops".to_string()]);
    assert_eq!(applied.teams, vec!["Backend".to_string()]);
    assert_eq!(applied.invited_emails, vec!["inv@acme.com".to_string()]);
    assert!(applied.already_there.iter().any(|n| n == "Alice Ops"));
    assert!(applied.already_there.iter().any(|n| n == "Platform"));

    // Invalid rule_id UUID -> ActionFailure::BadData
    let bad_rule = PreparedPolicyAddition {
        rule_id: "not-a-uuid".to_string(),
        ..partial_addition
    };
    assert!(matches!(
        add_responders_to_existing_rule(&paid_ctx, &bad_rule, &[], &all_uids, &paid_ctx.props)
            .await,
        Err(ActionFailure::BadData(_))
    ));

    // 8. Adding a second policy makes unnamed policy check ask which one
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug", "isArchived")
           VALUES ($1, 1, $2, 'Secondary', 'secondary', FALSE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;
    assert!(action
        .check(&Map::new(), &paid_ctx)
        .await
        .is_some_and(|r| r.told_model.contains("2 on-call policies")));

    Ok(())
}
