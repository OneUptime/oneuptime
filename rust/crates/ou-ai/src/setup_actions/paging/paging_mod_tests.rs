//! Unit and live PostgreSQL tests covering `setup_actions/paging/mod.rs`.

use std::sync::Arc;

use ou_db_pg::{
    InteractionProps, PgService, PgServiceConfig, PlanType, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission,
};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::super::plan_limits::PlanLimits;
use super::*;
use crate::incidents_tool_reads::{
    install_incidents_tool_reader, IncidentsToolRead, IncidentsToolReader, NOT_READ_HERE,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The incidents domain, by which nothing reaches `person`, the one it knows.
#[derive(Debug)]
struct Incidents {
    project: Uuid,
    person: Uuid,
}

#[async_trait::async_trait]
impl IncidentsToolReader for Incidents {
    async fn setup_health(
        &self,
        _project_id: Uuid,
        _props: &InteractionProps,
        _include_dismissed: bool,
    ) -> Result<IncidentsToolRead, String> {
        Err(NOT_READ_HERE.to_string())
    }

    async fn who_is_told(
        &self,
        _project_id: Uuid,
        _props: &InteractionProps,
        _monitor: &str,
    ) -> Result<IncidentsToolRead, String> {
        Err(NOT_READ_HERE.to_string())
    }

    async fn reach_of(&self, project_id: Uuid, user_id: Uuid) -> Result<Option<Reach>, String> {
        let is_known = project_id == self.project && user_id == self.person;
        Ok(is_known.then(Reach::default))
    }
}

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
        conversation: None,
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
        enterprise_features: None,
        page: None,
        project_llm: None,
        records_seen: None,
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

    // 5. is_mobile_app_offered & describe_missing_reach (each way asked for and not set up; without one, that nothing reaches them).
    assert!(is_mobile_app_offered(&paid_ctx).await);
    let every_way = [
        SetupReachMethod::Sms,
        SetupReachMethod::Call,
        SetupReachMethod::Push,
    ];
    let reach_by = |verified: &[&str], arriving: &[&str]| Reach {
        verified: verified.iter().map(ToString::to_string).collect(),
        arriving: arriving.iter().map(ToString::to_string).collect(),
    };
    let all = ["SMS", "Call", "Push"];
    let nothing = [NOTHING_REACHES_YOU];
    let every_way_missing = [
        NO_VERIFIED_PHONE_FOR_SMS,
        NO_VERIFIED_PHONE_FOR_CALLS,
        NO_MOBILE_APP,
    ];
    for (asked, reach, told) in [
        (&every_way[..], reach_by(&[], &[]), &every_way_missing[..]),
        (&[][..], reach_by(&[], &[]), &nothing[..]),
        // An email address alone is no way they asked for, and pages reach them all the same.
        (&[][..], reach_by(&["Email"], &["Email"]), &[][..]),
        (&every_way[..], reach_by(&all, &all), &[][..]),
        // A number that is verified is not missing; on a channel that is off, or when its last
        // pages were lost, it does not page them either.
        (&every_way[..], reach_by(&all, &["Call"]), &[][..]),
        (&every_way[..], reach_by(&all, &[]), &nothing[..]),
    ] {
        let sentences = describe_missing_reach(&paid_ctx, asked, &reach).await;
        let said: Vec<&str> = sentences.iter().map(|sentence| sentence.template).collect();
        assert_eq!(said, told, "{asked:?} {reach:?}");
    }
    // Without the incidents domain there is no readiness to ask, and nothing is claimed. With it,
    // it is asked of the person whose card it is.
    let missing = describe_my_missing_reach(&paid_ctx, &every_way).await;
    assert!(missing.is_empty());
    let person = paid_ctx.user_id().ok_or("the person")?;
    let incidents = Incidents {
        project: project_id,
        person,
    };
    assert!(install_incidents_tool_reader(Arc::new(incidents)));
    let missing = describe_my_missing_reach(&paid_ctx, &every_way).await;
    assert_eq!(missing.len(), every_way.len());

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

    // 7. resolve_responders with include_me_when_none = true and empty names -> includes_me!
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
