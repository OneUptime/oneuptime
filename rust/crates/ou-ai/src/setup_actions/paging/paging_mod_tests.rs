//! Unit and live PostgreSQL tests covering `setup_actions/paging/mod.rs`.

use std::sync::Arc;

use ou_db_pg::on_call_run_feed::OnCallRunFeedRelay;
use ou_db_pg::{
    InteractionProps, PgService, PgServiceConfig, PlanType, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission,
};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::super::plan_limits::PlanLimits;
use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn obj(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

fn owner_ctx(
    pool: sqlx::PgPool,
    service: Arc<PgService>,
    project_id: Uuid,
    user_id: Uuid,
    billing_enabled: bool,
    plan: Option<PlanType>,
) -> SetupActionContext {
    let mut props = InteractionProps {
        tenant_id: Some(project_id.to_string()),
        user_id: Some(user_id.to_string()),
        current_plan: plan,
        ..InteractionProps::default()
    };
    props.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission {
                permission: "ProjectOwner".to_string(),
                label_ids: Vec::new(),
                is_block_permission: false,
                scope: None,
                team_id: None,
                team_name: None,
            }],
            is_sso_sign_in_awaited: false,
        },
    );
    SetupActionContext {
        project_id,
        props,
        service,
        pool,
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
fn covers_pure_paging_helpers_words_and_escalation_formatting() {
    // SetupReachMethod & read_reach_methods deduplication.
    assert_eq!(SetupReachMethod::parse("SMS"), Some(SetupReachMethod::Sms));
    assert_eq!(
        SetupReachMethod::parse("call"),
        Some(SetupReachMethod::Call)
    );
    assert_eq!(
        SetupReachMethod::parse("push"),
        Some(SetupReachMethod::Push)
    );
    assert_eq!(
        SetupReachMethod::parse("email"),
        Some(SetupReachMethod::Email)
    );
    assert_eq!(SetupReachMethod::parse("pigeon"), None);
    let methods = read_reach_methods(&obj(json!({
        "reachMeBy": ["sms", "SMS", "call", "invalid", "push", "email"]
    })));
    assert_eq!(
        methods,
        vec![
            SetupReachMethod::Sms,
            SetupReachMethod::Call,
            SetupReachMethod::Push,
            SetupReachMethod::Email
        ]
    );

    // pages_people_already & project_pages_already singular/plural.
    assert!(!pages_people_already(PagingCounts::default()));
    assert!(pages_people_already(PagingCounts {
        policy_count: 1,
        incident_rule_count: 1,
        alert_rule_count: 0,
    }));
    let msg1 = project_pages_already(PagingCounts {
        policy_count: 1,
        incident_rule_count: 1,
        alert_rule_count: 0,
    });
    assert!(msg1.contains("1 on-call policy, 1 on-call rule"));
    let msg2 = project_pages_already(PagingCounts {
        policy_count: 2,
        incident_rule_count: 1,
        alert_rule_count: 2,
    });
    assert!(msg2.contains("2 on-call policies, 3 on-call rules"));

    // emails_invited_in_plan ignores non-invite calls and dedupes.
    let planned = vec![
        PlannedCall {
            name: "other_tool".to_string(),
            arguments: obj(json!({"emails": ["skip@example.com"]})),
        },
        PlannedCall {
            name: INVITE_PEOPLE.to_string(),
            arguments: obj(json!({"emails": ["Ana@Acme.com", "ben@acme.com"]})),
        },
        PlannedCall {
            name: INVITE_PEOPLE.to_string(),
            arguments: obj(json!({"emails": ["ana@acme.com"]})),
        },
    ];
    assert_eq!(
        emails_invited_in_plan(&planned),
        vec!["ana@acme.com".to_string(), "ben@acme.com".to_string()]
    );

    // describe_invited_for_person splits in-plan vs invited earlier.
    let earlier = vec![InvitedPerson {
        user_id: Uuid::new_v4().to_string(),
        email: "ben@acme.com".to_string(),
    }];
    let inv_sentences = describe_invited_for_person(
        &["ana@acme.com".to_string(), "ben@acme.com".to_string()],
        &earlier,
    );
    assert_eq!(inv_sentences.len(), 2);

    // describe_paged_for_person: you alone, you + others, others only.
    let _ = describe_paged_for_person(
        true,
        &[],
        &[],
        PAGES_YOU_LINE,
        PAGES_YOU_AND_OTHERS_LINE,
        PAGES_OTHERS_LINE,
    );
    let _ = describe_paged_for_person(
        true,
        &["Ana".to_string()],
        &["SRE".to_string()],
        PAGES_YOU_LINE,
        PAGES_YOU_AND_OTHERS_LINE,
        PAGES_OTHERS_LINE,
    );
    let _ = describe_paged_for_person(
        false,
        &["Ana".to_string()],
        &["SRE".to_string()],
        PAGES_YOU_LINE,
        PAGES_YOU_AND_OTHERS_LINE,
        PAGES_OTHERS_LINE,
    );

    // read_prepared_* + asks_for_escalation + describe_escalation_for_person + describe_level_in_english + describe_levels_done_in_english.
    let uid = Uuid::new_v4().to_string();
    let tid = Uuid::new_v4().to_string();
    let prep_args = obj(json!({
        "userIds": [uid, "not-a-uuid"],
        "teamIds": [tid],
        "otherPeople": ["Ana"],
        "pagedTeams": ["SRE"],
        "invitedEmails": ["New@Acme.com", "invalid"],
        "escalateTo": ["Bob"],
        "escalateUserIds": [uid],
        "escalateTeamIds": [tid],
        "escalatePeople": ["Bob"],
        "escalateTeamNames": ["Platform"],
        "escalateInvitedEmails": ["carol@acme.com"],
        "afterMinutes": 10,
        "repeatTimes": 2
    }));
    assert!(asks_for_escalation(&prep_args));
    let pr = read_prepared_responders(&prep_args);
    assert_eq!(pr.user_ids.len(), 1);
    assert_eq!(pr.invited_emails, vec!["new@acme.com"]);
    let pe = read_prepared_escalation(&prep_args);
    assert!(pe.is_escalating());
    assert_eq!(pe.after_minutes, 10);
    assert_eq!(pe.repeat_times, 2);
    assert_eq!(describe_escalation_for_person(&pe).len(), 2);

    // Repeat-only (no escalation targets) emits EACH_ROUND_WAITS_LINE + POLICY_STARTS_OVER_LINE.
    let repeat_only = PreparedEscalation {
        user_ids: Vec::new(),
        team_ids: Vec::new(),
        people: Vec::new(),
        teams: Vec::new(),
        invited_emails: Vec::new(),
        after_minutes: 1,
        repeat_times: 1,
    };
    assert_eq!(describe_escalation_for_person(&repeat_only).len(), 2);
    assert_eq!(
        describe_level_in_english(
            &["Bob".to_string()],
            &["Platform".to_string()],
            &["carol@acme.com".to_string()]
        ),
        "Bob, the Platform team, carol@acme.com (invited: paged once they join)"
    );
    assert_eq!(default_escalation_rule_name(2), "Level 2");
    assert!(!localized_first_policy_name(Some("en")).is_empty());
    assert!(!localized_first_policy_name(None).is_empty());

    let done_both = PolicyLevelsDone {
        second_level: true,
        repeat_times: 2,
        failures: vec!["some err".to_string()],
    };
    let s1 = describe_levels_done_in_english(&pe, &done_both);
    assert!(
        s1.contains("second escalation rule")
            && s1.contains("up to 2 more times")
            && s1.contains("Not set up: some err")
    );

    let done_rep = PolicyLevelsDone {
        second_level: false,
        repeat_times: 1,
        failures: Vec::new(),
    };
    let s2 = describe_levels_done_in_english(&repeat_only, &done_rep);
    assert!(s2.contains("1 minute") && s2.contains("1 more time."));
}

#[tokio::test]
async fn covers_live_postgres_paging_counts_responders_reach_and_levels() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "paging-mod-test".to_string(),
            ..PgServiceConfig::default()
        },
    ));
    let project_id = Uuid::new_v4();
    let me_id = Uuid::new_v4();
    let ana_id = Uuid::new_v4();
    let invited_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Acme', $2)"#,
    )
    .bind(project_id)
    .bind(format!("acme-{project_id}"))
    .execute(&pool)
    .await?;
    for (uid, name, email) in [
        (me_id, "Me Owner", format!("me-{me_id}@acme.com")),
        (ana_id, "Ana Smith", format!("ana-{ana_id}@acme.com")),
        (invited_id, "Pending Person", "pending@acme.com".to_string()),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
               VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(uid)
        .bind(name)
        .bind(&email)
        .bind(format!("u-{uid}"))
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'SRE', $3)"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("sre-{team_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation", "inviteeEmail")
           VALUES ($1, 1, $4, $5, $6, TRUE, NULL),
                  ($2, 1, $4, $5, $7, TRUE, NULL),
                  ($3, 1, $4, $5, $8, FALSE, 'pending@acme.com')"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .bind(me_id)
    .bind(ana_id)
    .bind(invited_id)
    .execute(&pool)
    .await?;

    let ctx = owner_ctx(
        pool.clone(),
        Arc::clone(&service),
        project_id,
        me_id,
        true,
        Some(PlanType::Free),
    );

    // 1. levels_plan_refusal on Free plan vs Growth plan.
    assert_eq!(
        levels_plan_refusal(&ctx, 1, 1),
        Some(FREE_PLAN_ESCALATION_RULE_LIMIT_MESSAGE)
    );
    assert_eq!(levels_plan_refusal(&ctx, 0, 1), None);
    let paid_ctx = owner_ctx(
        pool.clone(),
        Arc::clone(&service),
        project_id,
        me_id,
        true,
        Some(PlanType::Growth),
    );
    assert_eq!(levels_plan_refusal(&paid_ctx, 1, 1), None);

    // 2. read_paging_counts starts at 0, then increments when a policy is added.
    let c0 = read_paging_counts(&paid_ctx).await.ok_or("counts")?;
    assert_eq!(c0.policy_count, 0);

    let policy_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug",
               "isArchived", "repeatPolicyIfNoOneAcknowledges", "repeatPolicyIfNoOneAcknowledgesNoOfTimes")
           VALUES ($1, 1, $2, 'Default on-call policy', $3, FALSE, FALSE, 0)"#,
    )
    .bind(policy_id)
    .bind(project_id)
    .bind(format!("pol-{policy_id}"))
    .execute(&pool)
    .await?;
    let c1 = read_paging_counts(&paid_ctx).await.ok_or("counts")?;
    assert_eq!(c1.policy_count, 1);

    // 3. read_invited_people & read_invited_user_ids (waiting_only=true and false).
    assert!(
        read_invited_people(&paid_ctx, &["not-an-email".to_string()], true)
            .await
            .is_empty()
    );
    let waiting = read_invited_people(&paid_ctx, &["pending@acme.com".to_string()], true).await;
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].user_id, invited_id.to_string());
    let all_ids = read_invited_user_ids(
        &paid_ctx,
        &[
            "pending@acme.com".to_string(),
            format!("ana-{ana_id}@acme.com"),
        ],
    )
    .await;
    assert_eq!(all_ids.len(), 2);

    // 4. resolve_responders: accepted member, self, invited earlier, invited in plan, not found, valid & missing team!
    let resolved = resolve_responders(
        &paid_ctx,
        &[
            "Me Owner".to_string(),
            "Ana Smith".to_string(),
            "pending@acme.com".to_string(),
            "inplan@acme.com".to_string(),
            "Ghost User".to_string(),
        ],
        &["SRE".to_string(), "MissingTeam".to_string()],
        false,
        &["inplan@acme.com".to_string()],
        false,
    )
    .await?;
    assert!(resolved.includes_me);
    assert_eq!(resolved.people.len(), 1);
    assert_eq!(resolved.invited.len(), 2);
    assert_eq!(resolved.invited_earlier.len(), 1);
    assert_eq!(resolved.teams.len(), 1);
    assert_eq!(resolved.not_found, vec!["Ghost User", "MissingTeam"]);

    // 5. is_mobile_app_offered & describe_my_missing_reach (all channels missing -> warns SMS/Call/Push; empty asked -> NOTHING_REACHES_YOU).
    assert!(is_mobile_app_offered(&paid_ctx).await);
    let missing_all = describe_my_missing_reach(
        &paid_ctx,
        &[
            SetupReachMethod::Sms,
            SetupReachMethod::Call,
            SetupReachMethod::Push,
        ],
    )
    .await;
    assert_eq!(missing_all.len(), 3);
    let nothing = describe_my_missing_reach(&paid_ctx, &[]).await;
    assert_eq!(nothing.len(), 1);

    // 6. add_levels_to_new_policy:
    //    (a) no-op when not escalating & repeat_times == 0.
    let noop = add_levels_to_new_policy(
        &paid_ctx,
        policy_id,
        &PreparedEscalation {
            user_ids: Vec::new(),
            team_ids: Vec::new(),
            people: Vec::new(),
            teams: Vec::new(),
            invited_emails: Vec::new(),
            after_minutes: 30,
            repeat_times: 0,
        },
        &[],
    )
    .await;
    assert!(!noop.second_level && noop.repeat_times == 0 && noop.failures.is_empty());

    //    (b) missing first escalation rule records failure while still creating second level & setting repeat!
    let esc = PreparedEscalation {
        user_ids: vec![ana_id.to_string()],
        team_ids: vec![team_id.to_string()],
        people: vec!["Ana Smith".to_string()],
        teams: vec!["SRE".to_string()],
        invited_emails: Vec::new(),
        after_minutes: 10,
        repeat_times: 2,
    };
    let done_missing_first =
        add_levels_to_new_policy(&paid_ctx, policy_id, &esc, &[invited_id.to_string()]).await;
    assert_eq!(done_missing_first.failures.len(), 1);
    assert!(done_missing_first.second_level);
    assert_eq!(done_missing_first.repeat_times, 2);

    //    (c) with existing Level 1 rule having escalateAfterInMinutes=30 -> updates Level 1 wait to 5!
    let pol2 = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug",
               "isArchived", "repeatPolicyIfNoOneAcknowledges", "repeatPolicyIfNoOneAcknowledgesNoOfTimes")
           VALUES ($1, 1, $2, 'Pol 2', $3, FALSE, FALSE, 0)"#,
    )
    .bind(pol2)
    .bind(project_id)
    .bind(format!("pol2-{pol2}"))
    .execute(&pool)
    .await?;
    let rule1_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "version", "projectId",
               "onCallDutyPolicyId", "name", "order", "escalateAfterInMinutes")
           VALUES ($1, 1, $2, $3, 'Level 1', 1, 30)"#,
    )
    .bind(rule1_id)
    .bind(project_id)
    .bind(pol2)
    .execute(&pool)
    .await?;
    let esc2 = PreparedEscalation {
        after_minutes: 5,
        repeat_times: 1,
        ..esc
    };
    let done_ok = add_levels_to_new_policy(&paid_ctx, pol2, &esc2, &[]).await;
    assert!(done_ok.failures.is_empty());
    assert!(done_ok.second_level);
    assert_eq!(done_ok.repeat_times, 1);
    let updated_wait: i32 = sqlx::query_scalar(
        r#"SELECT "escalateAfterInMinutes" FROM "OnCallDutyPolicyEscalationRule" WHERE "_id" = $1"#,
    )
    .bind(rule1_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(updated_wait, 5);

    // 7. Verified SMS, Call, and Push rows -> describe_my_missing_reach returns empty!
    sqlx::query(
        r#"INSERT INTO "UserSMS" ("_id", "version", "projectId", "userId", "phone", "isVerified", "isAddedByAdmin", "verificationCode", "verificationFailedAttempts")
           VALUES ($1, 1, $2, $3, '+15551112222', TRUE, FALSE, '123456', 0)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(me_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserCall" ("_id", "version", "projectId", "userId", "phone", "isVerified", "isAddedByAdmin", "verificationCode", "verificationFailedAttempts")
           VALUES ($1, 1, $2, $3, '+15551112222', TRUE, FALSE, '123456', 0)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(me_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserPush" ("_id", "version", "projectId", "userId", "deviceToken", "deviceType", "isVerified", "criticalAlertSound", "criticalAlertVolume")
           VALUES ($1, 1, $2, $3, 'push-tok', 'iOS', TRUE, 'default', 100)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(me_id)
    .execute(&pool)
    .await?;
    let missing_after = describe_my_missing_reach(
        &paid_ctx,
        &[
            SetupReachMethod::Sms,
            SetupReachMethod::Call,
            SetupReachMethod::Push,
        ],
    )
    .await;
    assert!(missing_after.is_empty());

    // resolve_responders with include_me_when_none = true and empty names -> includes_me!
    let me_only = resolve_responders(&paid_ctx, &[], &[], true, &[], true).await?;
    assert!(me_only.includes_me);

    // 8. GlobalConfig onboardingOptions hiding mobileApp -> is_mobile_app_offered returns false!
    let gc_id: Option<Uuid> =
        sqlx::query_scalar(r#"SELECT "_id" FROM "GlobalConfig" WHERE "deletedAt" IS NULL LIMIT 1"#)
            .fetch_optional(&pool)
            .await?;
    let gc_id = match gc_id {
        Some(id) => id,
        None => {
            let id = Uuid::new_v4();
            sqlx::query(r#"INSERT INTO "GlobalConfig" ("_id", "version") VALUES ($1, 1)"#)
                .bind(id)
                .execute(&pool)
                .await?;
            id
        }
    };
    sqlx::query(r#"UPDATE "GlobalConfig" SET "helpAndSupport" = $2 WHERE "_id" = $1"#)
        .bind(gc_id)
        .bind(json!({"mobileApp": {"choice": "hidden"}}))
        .execute(&pool)
        .await?;
    assert!(!is_mobile_app_offered(&paid_ctx).await);

    // 9. Unauthorized caller in add_levels_to_new_policy hits all 3 failure recording branches
    //    (1st-level wait update failure, 2nd-level rule create failure, repeat update failure)!
    let mut readonly_props = InteractionProps {
        tenant_id: Some(project_id.to_string()),
        user_id: Some(me_id.to_string()),
        ..InteractionProps::default()
    };
    readonly_props.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission {
                permission: "ReadOnCallDutyPolicyEscalationRule".to_string(),
                label_ids: Vec::new(),
                is_block_permission: false,
                scope: None,
                team_id: None,
                team_name: None,
            }],
            is_sso_sign_in_awaited: false,
        },
    );
    let readonly_ctx = SetupActionContext {
        props: readonly_props,
        ..paid_ctx
    };
    let done_err = add_levels_to_new_policy(&readonly_ctx, pol2, &esc2, &[]).await;
    assert_eq!(done_err.failures.len(), 3, "{:?}", done_err.failures);
    // Also test read failure when caller lacks ReadOnCallDutyPolicyEscalationRule entirely.
    let no_perm_ctx = SetupActionContext {
        props: InteractionProps {
            tenant_id: Some(project_id.to_string()),
            user_id: Some(me_id.to_string()),
            ..InteractionProps::default()
        },
        ..readonly_ctx
    };
    let done_no_read = add_levels_to_new_policy(&no_perm_ctx, pol2, &esc2, &[]).await;
    assert_eq!(
        done_no_read.failures.len(),
        3,
        "{:?}",
        done_no_read.failures
    );

    Ok(())
}
