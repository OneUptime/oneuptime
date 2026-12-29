//! Whom a project's pages reach (`WhoIsToldService.resolvePaging` and what it reads), over
//! Node's tables: a policy's first and later levels as they stand right now - teams, people,
//! schedules, a person away with somebody covering, somebody who left the project - how a page
//! of a severity reaches each person - their rules, the fallback, a channel the project
//! switched off - the project's channels, and the breaks they make.

use chrono::{Duration, DurationRound, Utc};
use ou_domain_incidents::pg::{PgIncidentsStore, PgOnCallStore};
use ou_domain_incidents::rules::{matches_rule, LegacyRuleFilter, MonitorRuleInfo, RuleSubject};
use ou_domain_incidents::state::{
    IncidentsDomainState, IncidentsSharedParts, IncidentsStore, ManualClock, OnCallStore,
    ReferenceAiDraftProvider, ReferenceTranscriptProvider, UndeliveredNotificationDispatcher,
};
use ou_domain_incidents::who_is_told::context::{read_project_context, ServerSettings};
use ou_domain_incidents::who_is_told::model::{
    get_breaks, BreakChannel, BreakKind, Channel, Channels, Criteria, EscalationLevel, Event,
    OwnerAddedBy, OwnerProblem, Person, PersonProblem, ProjectFacts, RecordKind, RepeatPolicy,
    ServerChannel,
};
use ou_domain_incidents::who_is_told::paging::{Paging, PagingRule};
use ou_domain_incidents::who_is_told::record_rules::{
    rule_matches, DraftRecord, InheritSource, RecordRule, RuleColumns, RuleMonitor,
};
use ou_domain_incidents::who_is_told::resolve::{read_chain_monitors, resolve_project};
use ou_domain_incidents::who_is_told::resources::{
    configured_resources, linked_resources, ResourcesRead,
};
use ou_domain_incidents::who_is_told::targets::{NotPaged, ReachedThrough};
use serde_json::json;
use sqlx::PgPool;
use std::collections::HashSet;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SECRET: &str = "who-is-told-secret";
const INCIDENT_RULES: &str = "When incident on-call policy is executed";

async fn exec(pool: &PgPool, sql: &str, ids: &[Uuid]) -> TestResult {
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.to_string()));
    for id in ids {
        query = query.bind(*id);
    }
    query.execute(pool).await?;
    Ok(())
}

async fn add_user(pool: &PgPool, name: &str) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "name", "slug", "isEmailVerified", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(id)
    .bind(format!("{}@acme.test", id.simple()))
    .bind(name)
    .bind(format!("user-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(id)
}

async fn add_team(pool: &PgPool, project: Uuid, name: &str) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, 1, NOW(), NOW())"#,
    )
    .bind(id)
    .bind(project)
    .bind(name)
    .bind(format!("team-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(id)
}

async fn add_member(
    pool: &PgPool,
    project: Uuid,
    team: Uuid,
    user: Uuid,
    accepted: bool,
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "teamId", "projectId", "userId", "hasAcceptedInvitation", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, $5, 1, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(team)
    .bind(project)
    .bind(user)
    .bind(accepted)
    .execute(pool)
    .await?;
    Ok(())
}

/// A method of a person's, and - when `severity` is given - a rule of theirs that pages it for
/// incidents of that severity.
async fn add_method(
    pool: &PgPool,
    project: Uuid,
    user: Uuid,
    table: &str,
    rule_column: &str,
    severity: Option<Uuid>,
) -> TestResult<Uuid> {
    let method = Uuid::new_v4();
    let address = if table == "UserEmail" {
        ("email", format!("{}@pager.test", method.simple()))
    } else {
        ("phone", "+15550100001".to_string())
    };
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "{table}" ("_id", "projectId", "userId", "{}", "verificationCode", "isVerified",
               "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, '123456', true, 1, NOW(), NOW())"#,
        address.0
    )))
    .bind(method)
    .bind(project)
    .bind(user)
    .bind(address.1)
    .execute(pool)
    .await?;
    if let Some(severity) = severity {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "UserNotificationRule" ("_id", "projectId", "userId", "ruleType",
                   "incidentSeverityId", "{rule_column}", "notifyAfterMinutes", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, 0, 1, NOW(), NOW())"#
        )))
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(user)
        .bind(INCIDENT_RULES)
        .bind(severity)
        .bind(method)
        .execute(pool)
        .await?;
    }
    Ok(method)
}

async fn add_rule(pool: &PgPool, project: Uuid, policy: Uuid, order: i32) -> TestResult<Uuid> {
    let rule = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "projectId", "onCallDutyPolicyId", "name", "order", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, $5, 1, NOW(), NOW())"#,
    )
    .bind(rule)
    .bind(project)
    .bind(policy)
    .bind(format!("Level {order}"))
    .bind(order)
    .execute(pool)
    .await?;
    Ok(rule)
}

async fn rule_names(
    pool: &PgPool,
    table: &str,
    column: &str,
    project: Uuid,
    policy: Uuid,
    rule: Uuid,
    named: Uuid,
) -> TestResult {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "{table}" ("_id", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "{column}", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, $5, 1, NOW(), NOW())"#
    )))
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(policy)
    .bind(rule)
    .bind(named)
    .execute(pool)
    .await?;
    Ok(())
}

pub(crate) fn state_of(pool: &PgPool, clock: Arc<ManualClock>) -> Arc<IncidentsDomainState> {
    let incidents: Arc<dyn IncidentsStore> = Arc::new(PgIncidentsStore::new(pool.clone()));
    let oncall: Arc<dyn OnCallStore> = Arc::new(PgOnCallStore::new(pool.clone(), SECRET, None));
    IncidentsDomainState::new(
        Arc::new(ou_base_api::InMemoryAuthResolver::default()),
        incidents,
        oncall,
        Arc::new(ReferenceAiDraftProvider),
        Arc::new(ReferenceTranscriptProvider::default()),
        Arc::new(UndeliveredNotificationDispatcher),
        SECRET,
        clock,
        IncidentsSharedParts::in_process(),
    )
}

#[tokio::test]
async fn a_policy_reaches_whom_its_levels_page_now_by_what_each_person_is_paged_by() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Uuid::new_v4();
    // Calls are off in the project; texts, WhatsApp and Telegram are on. On OneUptime Cloud,
    // with nothing left to pay for them.
    exec(
        &pool,
        r#"INSERT INTO "Project" ("_id", "name", "slug", "enableSmsNotifications", "enableCallNotifications",
               "enableWhatsAppNotifications", "enableTelegramNotifications",
               "smsOrCallCurrentBalanceInUSDCents", "enableAutoRechargeSmsOrCallBalance", "createdAt", "updatedAt", "version")
           VALUES ($1, 'Acme', 'acme-' || $1::text, TRUE, FALSE, TRUE, TRUE, 0, FALSE, NOW(), NOW(), 1)"#,
        &[project],
    )
    .await?;
    let severity = Uuid::new_v4();
    exec(
        &pool,
        r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Critical', 'critical-' || $1::text, '#dc2626', 1, 1, NOW(), NOW())"#,
        &[severity, project],
    )
    .await?;

    let ana = add_user(&pool, "Ana").await?;
    let pat = add_user(&pool, "Pat").await?;
    let bob = add_user(&pool, "Bob").await?;
    let cid = add_user(&pool, "Cid").await?;
    let dee = add_user(&pool, "Dee").await?;
    let eve = add_user(&pool, "Eve").await?;
    let platform = add_team(&pool, project, "Platform").await?;
    let everyone = add_team(&pool, project, "Everyone").await?;
    let empty = add_team(&pool, project, "Nobody yet").await?;
    add_member(&pool, project, platform, ana, true).await?;
    add_member(&pool, project, platform, pat, false).await?;
    for member in [bob, cid, dee] {
        add_member(&pool, project, everyone, member, true).await?;
    }
    add_member(&pool, project, empty, pat, false).await?;
    // Eve left the project: she is in none of its teams.

    // Ana is texted by a rule of hers; Cid has no rule, and the fallback emails him; Dee is
    // called by a rule of hers, while calls are off in the project.
    add_method(&pool, project, ana, "UserSMS", "userSmsId", Some(severity)).await?;
    add_method(&pool, project, cid, "UserEmail", "userEmailId", None).await?;
    add_method(
        &pool,
        project,
        dee,
        "UserCall",
        "userCallId",
        Some(severity),
    )
    .await?;

    // Bob is away, and Cid covers for him.
    let now = Utc::now().duration_trunc(Duration::minutes(1))?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyUserOverride" ("_id", "projectId", "overrideUserId",
               "routeAlertsToUserId", "startsAt", "endsAt", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, $5, $6, 1, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(bob)
    .bind(cid)
    .bind(now - Duration::hours(1))
    .bind(now + Duration::days(1))
    .execute(&pool)
    .await?;

    // Schedule Primary: Dee on call around the clock.
    let schedule = Uuid::new_v4();
    exec(
        &pool,
        r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "projectId", "name", "slug", "timezone", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Primary', 'primary-' || $1::text, 'UTC', 1, NOW(), NOW())"#,
        &[schedule, project],
    )
    .await?;
    let layer = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyScheduleLayer" ("_id", "projectId", "onCallDutyPolicyScheduleId",
               "name", "order", "startsAt", "handOffTime", "rotation", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, 'Layer 1', 1, $4, $4, $5, 1, NOW(), NOW())"#,
    )
    .bind(layer)
    .bind(project)
    .bind(schedule)
    .bind(now - Duration::days(3))
    .bind(json!({"_type": "Recurring", "value": {"intervalType": "Week", "intervalCount": {"_type": "PositiveNumber", "value": 1}}}))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyScheduleLayerUser" ("_id", "projectId", "onCallDutyPolicyScheduleId",
               "onCallDutyPolicyScheduleLayerId", "userId", "order", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, $5, 1, 1, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(schedule)
    .bind(layer)
    .bind(dee)
    .execute(&pool)
    .await?;

    // Policy Payments: its first level pages team Platform, Bob, Eve and the schedule; its
    // second, a team with nobody in it yet. It repeats, 0 times.
    let policy = Uuid::new_v4();
    exec(
        &pool,
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "projectId", "name", "slug", "repeatPolicyIfNoOneAcknowledges",
               "repeatPolicyIfNoOneAcknowledgesNoOfTimes", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Payments', 'payments-' || $1::text, TRUE, 0, 1, NOW(), NOW())"#,
        &[policy, project],
    )
    .await?;
    let first = add_rule(&pool, project, policy, 1).await?;
    let second = add_rule(&pool, project, policy, 2).await?;
    rule_names(
        &pool,
        "OnCallDutyPolicyEscalationRuleTeam",
        "teamId",
        project,
        policy,
        first,
        platform,
    )
    .await?;
    rule_names(
        &pool,
        "OnCallDutyPolicyEscalationRuleUser",
        "userId",
        project,
        policy,
        first,
        bob,
    )
    .await?;
    rule_names(
        &pool,
        "OnCallDutyPolicyEscalationRuleUser",
        "userId",
        project,
        policy,
        first,
        eve,
    )
    .await?;
    rule_names(
        &pool,
        "OnCallDutyPolicyEscalationRuleSchedule",
        "onCallDutyPolicyScheduleId",
        project,
        policy,
        first,
        schedule,
    )
    .await?;
    rule_names(
        &pool,
        "OnCallDutyPolicyEscalationRuleTeam",
        "teamId",
        project,
        policy,
        second,
        empty,
    )
    .await?;

    let clock = Arc::new(ManualClock::new(now));
    let state = state_of(&pool, clock);
    let server = ServerSettings {
        is_billing_enabled: true,
        ..ServerSettings::default()
    };
    let context = read_project_context(&pool, &state, &server, project).await?;
    assert_eq!(
        context.channels,
        Channels {
            is_billing_enabled: true,
            is_sms_on: true,
            is_call_on: false,
            is_whatsapp_on: true,
            is_telegram_on: true,
            has_own_twilio_for_sms: false,
            has_own_twilio_for_calls: false,
            balance_in_usd_cents: Some(0),
            is_auto_recharge_on: Some(false),
            is_push_off: false,
            server_can_send_email: None,
            server_can_send_sms: None,
            server_can_call: None,
        }
    );
    assert_eq!(context.channels_off, vec![Channel::Call]);
    assert!(context.is_fallback_enabled);
    assert!(context.project_has_on_call_policies);
    assert!(!context.project_has_incident_on_call_rules);
    assert_eq!(context.incident_severities.len(), 1);

    // An account of the project's own is any provider's.
    sqlx::query(
        r#"INSERT INTO "ProjectCallSMSConfig" ("version", "projectId", "name", "slug",
               "providerType", "isProjectDefaultForSms", "providerConfig")
           VALUES (1, $1, 'Ours', 'ours', 'Gateway', TRUE, $2)"#,
    )
    .bind(project)
    .bind(serde_json::json!({ "url": "https://sms.example.com/send" }))
    .execute(&pool)
    .await?;
    let own = read_project_context(&pool, &state, &server, project).await?;
    assert!(own.channels.has_own_twilio_for_sms);
    assert!(!own.channels.has_own_twilio_for_calls);
    sqlx::query(r#"DELETE FROM "ProjectCallSMSConfig""#)
        .execute(&pool)
        .await?;

    let mut paging = Paging::new(&pool, &state, &server, &context, now);
    let resolved = paging
        .resolve_paging(
            RecordKind::Incident,
            severity,
            &[policy.to_string()],
            true,
            &[PagingRule {
                id: "rule".to_string(),
                name: "Every incident".to_string(),
                policy_ids: vec![policy.to_string(), Uuid::new_v4().to_string()],
            }],
            false,
        )
        .await?;
    assert_eq!(
        resolved.policies.len(),
        1,
        "another project's policy is never paged"
    );
    let paged = &resolved.policies[0];
    assert_eq!(paged.name, "Payments");
    assert!(paged.is_named_by_criteria);
    assert_eq!(paged.rule_ids, vec!["rule".to_string()]);
    assert_eq!(paged.level_count, 2);
    assert_eq!(
        paged.repeat_policy,
        Some(RepeatPolicy {
            is_enabled: true,
            repeat_times: 0,
            is_broken: true,
        })
    );
    // Platform's accepted member, who covers for Bob, and who is on call, each with what brings
    // the page to them - not Pat, who has not joined, nor Eve, who left.
    assert_eq!(
        paged.people,
        vec![
            Person {
                user_id: ana.to_string(),
                name: "Ana".to_string(),
                reached_through: Some(ReachedThrough::Team("Platform".to_string())),
                channels: vec![Channel::Sms],
                channels_at_once: vec![Channel::Sms],
                is_fallback: false,
                is_reachable: true,
                problem: None,
                channels_off: Vec::new(),
            },
            Person {
                user_id: cid.to_string(),
                name: "Cid".to_string(),
                reached_through: Some(ReachedThrough::CoveringFor("Bob".to_string())),
                channels: vec![Channel::Email],
                channels_at_once: vec![Channel::Email],
                is_fallback: true,
                is_reachable: true,
                problem: None,
                channels_off: Vec::new(),
            },
            Person {
                user_id: dee.to_string(),
                name: "Dee".to_string(),
                reached_through: Some(ReachedThrough::Schedule("Primary".to_string())),
                channels: vec![Channel::Call],
                channels_at_once: Vec::new(),
                is_fallback: false,
                is_reachable: false,
                problem: Some(PersonProblem::ChannelsOff),
                channels_off: vec![Channel::Call],
            },
        ]
    );
    assert_eq!(
        paged.not_paged,
        vec![NotPaged::NotProjectMember("Eve".to_string())]
    );
    assert_eq!(
        paged.later_levels,
        vec![EscalationLevel {
            order: 2,
            escalate_after_in_minutes: None,
            people: Vec::new(),
            not_paged: vec![NotPaged::TeamHasNoMembers("Nobody yet".to_string())],
        }]
    );

    let criteria = [Criteria {
        status_name: Some("Offline".to_string()),
        events: vec![Event {
            policies: resolved.policies.clone(),
            ..Event::new(RecordKind::Incident)
        }],
    }];
    let breaks = get_breaks(
        &criteria,
        &context.channels,
        &ProjectFacts {
            project_has_incident_on_call_rules: context.project_has_incident_on_call_rules,
            project_has_alert_on_call_rules: context.project_has_alert_on_call_rules,
            project_has_on_call_policies: context.project_has_on_call_policies,
        },
        &|_| false,
    );
    assert_eq!(
        breaks
            .iter()
            .map(|brk| (brk.kind, brk.level_order, brk.channel))
            .collect::<Vec<_>>(),
        vec![
            (BreakKind::PolicyLaterLevelReachesNobody, Some(2), None),
            (BreakKind::PolicyBrokenRepeatLoop, None, None),
            (
                BreakKind::ChannelOff,
                None,
                Some(BreakChannel::Page(Channel::Call))
            ),
            (BreakKind::NoBalance, None, None),
        ]
    );

    // Dee verifies an address too: with calls off, a page falls back to it.
    add_method(&pool, project, dee, "UserEmail", "userEmailId", None).await?;
    let resolved = Paging::new(&pool, &state, &server, &context, now)
        .resolve_paging(
            RecordKind::Incident,
            severity,
            &[policy.to_string()],
            true,
            &[],
            false,
        )
        .await?;
    let reached = resolved.policies[0]
        .people
        .iter()
        .find(|person| person.name == "Dee");
    assert_eq!(
        reached,
        Some(&Person {
            user_id: dee.to_string(),
            name: "Dee".to_string(),
            reached_through: Some(ReachedThrough::Schedule("Primary".to_string())),
            channels: vec![Channel::Email],
            channels_at_once: vec![Channel::Email],
            is_fallback: true,
            is_reachable: true,
            problem: None,
            channels_off: vec![Channel::Call],
        })
    );

    // Dee is away from another schedule, which changes nothing here; then from this one, where Eve
    // was to cover, who left; then Ana does, whom the level reaches through her team already.
    let another = Uuid::new_v4();
    exec(
        &pool,
        r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "projectId", "name", "slug", "timezone", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Secondary', 'secondary-' || $1::text, 'UTC', 1, NOW(), NOW())"#,
        &[another, project],
    )
    .await?;
    for (away_from, cover, people) in [
        (another, ana, vec!["Ana", "Cid", "Dee"]),
        (schedule, eve, vec!["Ana", "Cid", "Dee"]),
        (schedule, ana, vec!["Ana", "Cid"]),
    ] {
        exec(
            &pool,
            r#"DELETE FROM "OnCallDutyPolicyUserOverride" WHERE "onCallDutyPolicyScheduleId" IS NOT NULL AND "projectId" = $1"#,
            &[project],
        )
        .await?;
        exec(
            &pool,
            r#"INSERT INTO "OnCallDutyPolicyUserOverride" ("_id", "projectId", "onCallDutyPolicyScheduleId",
                   "overrideUserId", "routeAlertsToUserId", "startsAt", "endsAt", "version", "createdAt", "updatedAt")
               VALUES (gen_random_uuid(), $1, $2, $3, $4, NOW() - INTERVAL '1 hour', NOW() + INTERVAL '1 day', 1, NOW(), NOW())"#,
            &[project, away_from, dee, cover],
        )
        .await?;
        let resolved = Paging::new(&pool, &state, &server, &context, now)
            .resolve_paging(
                RecordKind::Incident,
                severity,
                &[policy.to_string()],
                true,
                &[],
                false,
            )
            .await?;
        let mut reached: Vec<&str> = resolved.policies[0]
            .people
            .iter()
            .map(|person| person.name.as_str())
            .collect();
        reached.sort_unstable();
        assert_eq!(reached, people, "{away_from} covered by {cover}");
    }
    Ok(())
}

#[tokio::test]
async fn a_policy_with_no_levels_and_one_whose_schedule_is_in_its_off_hours() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Uuid::new_v4();
    exec(
        &pool,
        r#"INSERT INTO "Project" ("_id", "name", "slug", "disableOnCallNotificationFallback", "createdAt", "updatedAt", "version")
           VALUES ($1, 'Acme', 'acme-' || $1::text, TRUE, NOW(), NOW(), 1)"#,
        &[project],
    )
    .await?;
    let severity = Uuid::new_v4();
    let empty_policy = Uuid::new_v4();
    let office_policy = Uuid::new_v4();
    for (policy, name) in [(empty_policy, "Empty"), (office_policy, "Office")] {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicy" ("_id", "projectId", "name", "slug", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, 1, NOW(), NOW())"#,
        )
        .bind(policy)
        .bind(project)
        .bind(name)
        .bind(format!("policy-{}", policy.simple()))
        .execute(&pool)
        .await?;
    }
    // An office-hours schedule, 08:00 to 16:00 UTC, read at 20:00: in its off hours.
    let today = Utc::now().duration_trunc(Duration::days(1))?;
    let now = today + Duration::hours(20);
    let ana = add_user(&pool, "Ana").await?;
    let team = add_team(&pool, project, "Office").await?;
    add_member(&pool, project, team, ana, true).await?;
    let schedule = Uuid::new_v4();
    exec(
        &pool,
        r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "projectId", "name", "slug", "timezone", "coversOnlyActiveHours", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Office', 'office-' || $1::text, 'UTC', TRUE, 1, NOW(), NOW())"#,
        &[schedule, project],
    )
    .await?;
    let layer = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyScheduleLayer" ("_id", "projectId", "onCallDutyPolicyScheduleId",
               "name", "order", "startsAt", "handOffTime", "rotation", "restrictionTimes", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, 'Layer 1', 1, $4, $4, $5, $6, 1, NOW(), NOW())"#,
    )
    .bind(layer)
    .bind(project)
    .bind(schedule)
    .bind(today - Duration::days(7))
    .bind(json!({"_type": "Recurring", "value": {"intervalType": "Day", "intervalCount": {"_type": "PositiveNumber", "value": 1}}}))
    .bind(json!({"_type": "RestrictionTimes", "value": {
        "restictionType": "Daily",
        "dayRestrictionTimes": {
            "startTime": {"_type": "DateTime", "value": "2026-01-01T08:00:00.000Z"},
            "endTime": {"_type": "DateTime", "value": "2026-01-01T16:00:00.000Z"}
        },
        "weeklyRestrictionTimes": []
    }}))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyScheduleLayerUser" ("_id", "projectId", "onCallDutyPolicyScheduleId",
               "onCallDutyPolicyScheduleLayerId", "userId", "order", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, $5, 1, 1, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(schedule)
    .bind(layer)
    .bind(ana)
    .execute(&pool)
    .await?;
    let level = add_rule(&pool, project, office_policy, 1).await?;
    rule_names(
        &pool,
        "OnCallDutyPolicyEscalationRuleSchedule",
        "onCallDutyPolicyScheduleId",
        project,
        office_policy,
        level,
        schedule,
    )
    .await?;

    let state = state_of(&pool, Arc::new(ManualClock::new(now)));
    // Self-hosted, with nothing set up to send email, SMS or calls.
    let server = ServerSettings::default();
    let context = read_project_context(&pool, &state, &server, project).await?;
    assert!(!context.is_fallback_enabled);
    assert_eq!(
        (
            context.channels.server_can_send_email,
            context.channels.server_can_send_sms,
            context.channels.server_can_call,
            context.channels.balance_in_usd_cents,
        ),
        (Some(false), Some(false), Some(false), None)
    );
    let mut paging = Paging::new(&pool, &state, &server, &context, now);
    let resolved = paging
        .resolve_paging(
            RecordKind::Incident,
            severity,
            &[empty_policy.to_string(), office_policy.to_string()],
            true,
            &[],
            false,
        )
        .await?;
    let (empty, office) = (&resolved.policies[0], &resolved.policies[1]);
    assert_eq!(
        (empty.level_count, empty.not_paged.as_slice()),
        (0, &[][..])
    );
    assert_eq!(office.level_count, 1);
    assert_eq!(office.people, Vec::new());
    let hours_begin = today + Duration::days(1) + Duration::hours(8);
    assert_eq!(
        office.not_paged,
        vec![NotPaged::OffHours("Office".to_string(), hours_begin)]
    );
    let criteria = [Criteria {
        status_name: None,
        events: vec![Event {
            policies: resolved.policies.clone(),
            ..Event::new(RecordKind::Incident)
        }],
    }];
    let breaks = get_breaks(
        &criteria,
        &context.channels,
        &ProjectFacts::default(),
        &|_| false,
    );
    // Off hours are no break; a policy with no escalation rules is, and so is email the
    // server can't send - an owner is emailed of what opens. Nobody is texted or called.
    assert_eq!(
        breaks
            .iter()
            .map(|brk| (brk.kind, brk.channel))
            .collect::<Vec<_>>(),
        vec![
            (BreakKind::PolicyHasNoLevels, None),
            (
                BreakKind::ServerCannotSend,
                Some(BreakChannel::Server(ServerChannel::Email))
            ),
        ]
    );
    Ok(())
}

pub(crate) fn object_id(id: Uuid) -> serde_json::Value {
    json!({ "_type": "ObjectID", "value": id.to_string() })
}

/// Steps with one criteria, as the Dashboard saves them: it sets `status`, opens `incident`
/// and `alert` when given.
pub(crate) fn monitor_steps(
    status: Uuid,
    incident: Option<serde_json::Value>,
    alert: Option<serde_json::Value>,
) -> serde_json::Value {
    json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-1",
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [{
                                "_type": "MonitorCriteriaInstance",
                                "value": {
                                    "id": "offline",
                                    "name": "Offline",
                                    "changeMonitorStatus": true,
                                    "monitorStatusId": object_id(status),
                                    "createIncidents": incident.is_some(),
                                    "incidents": incident.into_iter().collect::<Vec<_>>(),
                                    "createAlerts": alert.is_some(),
                                    "alerts": alert.into_iter().collect::<Vec<_>>()
                                }
                            }]
                        }
                    }
                }
            }]
        }
    })
}

/// A monitor of `project`, in status `status`.
pub(crate) async fn add_monitor(
    pool: &PgPool,
    (project, status): (Uuid, Uuid),
    name: &str,
    monitor_type: &str,
    is_turned_off: bool,
    steps: serde_json::Value,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType", "disableActiveMonitoring",
               "monitorSteps", "currentMonitorStatusId", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 1, NOW(), NOW())"#,
    )
    .bind(id)
    .bind(project)
    .bind(name)
    .bind(format!("monitor-{}", id.simple()))
    .bind(monitor_type)
    .bind(is_turned_off)
    .bind(steps)
    .bind(status)
    .execute(pool)
    .await?;
    Ok(id)
}

#[tokio::test]
async fn a_monitor_s_criteria_open_what_pages_the_policies_named_and_those_its_rules_match(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Uuid::new_v4();
    exec(
        &pool,
        r#"INSERT INTO "Project" ("_id", "name", "slug", "enableSmsNotifications",
               "smsOrCallCurrentBalanceInUSDCents", "createdAt", "updatedAt", "version")
           VALUES ($1, 'Acme', 'acme-' || $1::text, TRUE, 500, NOW(), NOW(), 1)"#,
        &[project],
    )
    .await?;
    let (critical, minor, warning) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    exec(
        &pool,
        r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Critical', 'critical-' || $1::text, '#dc2626', 1, 1, NOW(), NOW())"#,
        &[critical, project],
    )
    .await?;
    exec(
        &pool,
        r#"INSERT INTO "AlertSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Minor', 'minor-' || $1::text, '#f59e0b', 1, 1, NOW(), NOW())"#,
        &[minor, project],
    )
    .await?;
    exec(
        &pool,
        r#"INSERT INTO "AlertSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Warning', 'warning-' || $1::text, '#f59e0b', 2, 1, NOW(), NOW())"#,
        &[warning, project],
    )
    .await?;
    let offline = Uuid::new_v4();
    exec(
        &pool,
        r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color", "priority", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Offline', 'offline-' || $1::text, '#dc2626', 3, 1, NOW(), NOW())"#,
        &[offline, project],
    )
    .await?;

    // Named, a policy that pages Ana, texted; matched by a rule, one with no levels.
    let ana = add_user(&pool, "Ana").await?;
    let team = add_team(&pool, project, "Platform").await?;
    add_member(&pool, project, team, ana, true).await?;
    add_method(&pool, project, ana, "UserSMS", "userSmsId", Some(critical)).await?;
    let (named, matched) = (Uuid::new_v4(), Uuid::new_v4());
    for (policy, name) in [(named, "Named"), (matched, "Matched")] {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicy" ("_id", "projectId", "name", "slug", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, 1, NOW(), NOW())"#,
        )
        .bind(policy)
        .bind(project)
        .bind(name)
        .bind(format!("policy-{}", policy.simple()))
        .execute(&pool)
        .await?;
    }
    let level = add_rule(&pool, project, named, 1).await?;
    rule_names(
        &pool,
        "OnCallDutyPolicyEscalationRuleUser",
        "userId",
        project,
        named,
        level,
        ana,
    )
    .await?;
    // An incident rule on what the monitor's incidents are titled, and one on another title.
    for (pattern, policy) in [("^Checkout", matched), ("^Payments", named)] {
        let rule = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "IncidentOnCallRule" ("_id", "projectId", "name", "isEnabled", "incidentTitlePattern",
                   "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, TRUE, $4, 1, NOW(), NOW())"#,
        )
        .bind(rule)
        .bind(project)
        .bind(format!("Titles {pattern}"))
        .bind(pattern)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "IncidentOnCallRuleOnCallDutyPolicy" ("incidentOnCallRuleId", "onCallDutyPolicyId")
               VALUES ($1, $2)"#,
        )
        .bind(rule)
        .bind(policy)
        .execute(&pool)
        .await?;
    }

    let incident = json!({
        "id": "incident-1",
        "title": "{{monitorName}} is offline",
        "incidentSeverityId": object_id(critical),
        "onCallPolicyIds": [object_id(named), object_id(Uuid::new_v4())]
    });
    // An alert of a severity the project does not have opens at its first.
    let alert =
        json!({ "id": "alert-1", "title": "Slow", "alertSeverityId": object_id(Uuid::new_v4()) });
    let checkout = add_monitor(
        &pool,
        (project, offline),
        "Checkout",
        "Website",
        false,
        monitor_steps(offline, Some(incident.clone()), Some(alert)),
    )
    .await?;
    add_monitor(
        &pool,
        (project, offline),
        "By hand",
        "Manual",
        false,
        monitor_steps(offline, Some(incident.clone()), None),
    )
    .await?;
    add_monitor(
        &pool,
        (project, offline),
        "Off",
        "Website",
        true,
        monitor_steps(offline, Some(incident), None),
    )
    .await?;

    let state = state_of(&pool, Arc::new(ManualClock::new(Utc::now())));
    let server = ServerSettings {
        is_billing_enabled: true,
        ..ServerSettings::default()
    };
    let monitors = read_chain_monitors(&pool, project).await?;
    assert_eq!(
        monitors
            .iter()
            .map(|monitor| monitor.id.clone())
            .collect::<Vec<_>>(),
        vec![checkout.to_string()],
        "a Manual monitor and one turned off have no chain"
    );
    let resolved = resolve_project(&pool, &state, &server, project, &monitors, None).await?;
    assert_eq!(resolved.chains.len(), 1);
    let chain = &resolved.chains[0];
    assert_eq!(chain.monitor_name, "Checkout");
    assert_eq!(chain.criteria.len(), 1);
    let criteria = &chain.criteria[0];
    assert_eq!(criteria.status_name.as_deref(), Some("Offline"));
    let kinds: Vec<RecordKind> = criteria.events.iter().map(|event| event.kind).collect();
    assert_eq!(kinds, vec![RecordKind::Incident, RecordKind::Alert]);
    let incident = &criteria.events[0];
    // The policy the criteria names first, then the one the rule on its title matches; not
    // another project's, nor the one a rule on another title runs.
    assert_eq!(
        incident
            .policies
            .iter()
            .map(|policy| (policy.name.as_str(), policy.is_named_by_criteria))
            .collect::<Vec<_>>(),
        vec![("Named", true), ("Matched", false)]
    );
    assert_eq!(incident.policies[0].people[0].channels, vec![Channel::Sms]);
    assert_eq!(criteria.events[1].policies, Vec::new());
    assert_eq!(
        chain
            .breaks
            .iter()
            .map(|brk| (brk.kind, brk.policy_id.clone()))
            .collect::<Vec<_>>(),
        vec![
            (BreakKind::PolicyHasNoLevels, Some(matched.to_string())),
            (BreakKind::OnlyIncidentsHaveRules, None),
        ]
    );
    Ok(())
}

/// A rule of `table` of `project`, named `name`, with its columns as `columns` sets them.
pub(crate) async fn add_record_rule(
    pool: &PgPool,
    table: &str,
    project: Uuid,
    name: &str,
    columns: &[(&str, &str)],
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    let names: String = columns
        .iter()
        .map(|(column, _)| format!(r#", "{column}""#))
        .collect();
    let values: String = columns
        .iter()
        .map(|(_, value)| format!(", {value}"))
        .collect();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "{table}" ("_id", "projectId", "name", "isEnabled", "version", "createdAt", "updatedAt"{names})
           VALUES ($1, $2, $3, TRUE, 1, NOW(), NOW(){values})"#
    )))
    .bind(id)
    .bind(project)
    .bind(name)
    .execute(pool)
    .await?;
    Ok(id)
}

/// A row of a rule's link table.
pub(crate) async fn link(
    pool: &PgPool,
    table: &str,
    columns: (&str, &str),
    ids: (Uuid, Uuid),
) -> TestResult {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "{table}" ("{}", "{}") VALUES ($1, $2)"#,
        columns.0, columns.1
    )))
    .bind(ids.0)
    .bind(ids.1)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn what_opens_is_made_private_labelled_and_owned_by_its_rules_as_its_create_would(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Uuid::new_v4();
    let other_project = Uuid::new_v4();
    for (id, name) in [(project, "Acme"), (other_project, "Other")] {
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, NOW(), NOW(), 1)"#,
        )
        .bind(id)
        .bind(name)
        .bind(format!("project-{}", id.simple()))
        .execute(&pool)
        .await?;
    }
    let (critical, minor, offline, prod) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    exec(
        &pool,
        r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Critical', 'critical-' || $1::text, '#dc2626', 1, 1, NOW(), NOW())"#,
        &[critical, project],
    )
    .await?;
    exec(
        &pool,
        r#"INSERT INTO "AlertSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Minor', 'minor-' || $1::text, '#f59e0b', 1, 1, NOW(), NOW())"#,
        &[minor, project],
    )
    .await?;
    exec(
        &pool,
        r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color", "priority", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Offline', 'offline-' || $1::text, '#dc2626', 3, 1, NOW(), NOW())"#,
        &[offline, project],
    )
    .await?;
    exec(
        &pool,
        r#"INSERT INTO "Label" ("_id", "projectId", "name", "slug", "color", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'prod', 'prod-' || $1::text, '#000000', 1, NOW(), NOW())"#,
        &[prod, project],
    )
    .await?;

    // Ana is a member; Eve and Zed are not; team Ghost has only a pending invitation; team
    // Elsewhere is another project's.
    let (ana, eve, zed, pat) = (
        add_user(&pool, "Ana").await?,
        add_user(&pool, "Eve").await?,
        add_user(&pool, "Zed").await?,
        add_user(&pool, "Pat").await?,
    );
    let platform = add_team(&pool, project, "Platform").await?;
    add_member(&pool, project, platform, ana, true).await?;
    let ghost = add_team(&pool, project, "Ghost").await?;
    add_member(&pool, project, ghost, pat, false).await?;
    let elsewhere = add_team(&pool, other_project, "Elsewhere").await?;
    let (labelled, owned) = (Uuid::new_v4(), Uuid::new_v4());
    for (policy, name) in [(labelled, "Labelled"), (owned, "Owned")] {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicy" ("_id", "projectId", "name", "slug", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, 1, NOW(), NOW())"#,
        )
        .bind(policy)
        .bind(project)
        .bind(name)
        .bind(format!("policy-{}", policy.simple()))
        .execute(&pool)
        .await?;
    }

    // A privacy rule on the incident's title; a label rule that gives it its monitor's labels,
    // and an on-call rule for incidents labelled prod; an owner rule adding Zed and another
    // project's team; an alert on-call rule for alerts Ana owns.
    add_record_rule(
        &pool,
        "IncidentPrivacyRule",
        project,
        "Private",
        &[("incidentTitlePattern", "'^Checkout'")],
    )
    .await?;
    add_record_rule(
        &pool,
        "IncidentLabelRule",
        project,
        "Inherit",
        &[("inheritLabelsFromMonitors", "TRUE")],
    )
    .await?;
    let by_label =
        add_record_rule(&pool, "IncidentOnCallRule", project, "Prod incidents", &[]).await?;
    link(
        &pool,
        "IncidentOnCallRuleIncidentLabel",
        ("incidentOnCallRuleId", "labelId"),
        (by_label, prod),
    )
    .await?;
    link(
        &pool,
        "IncidentOnCallRuleOnCallDutyPolicy",
        ("incidentOnCallRuleId", "onCallDutyPolicyId"),
        (by_label, labelled),
    )
    .await?;
    let owner_rule =
        add_record_rule(&pool, "IncidentOwnerRule", project, "Payments owners", &[]).await?;
    link(
        &pool,
        "IncidentOwnerRuleOwnerUser",
        ("incidentOwnerRuleId", "userId"),
        (owner_rule, zed),
    )
    .await?;
    link(
        &pool,
        "IncidentOwnerRuleOwnerTeam",
        ("incidentOwnerRuleId", "teamId"),
        (owner_rule, elsewhere),
    )
    .await?;
    let by_owner = add_record_rule(
        &pool,
        "AlertOnCallRule",
        project,
        "Ana's alerts",
        &[(
            "criteria",
            &format!(
                "'{}'::jsonb",
                json!({ "schemaVersion": 1, "filterCondition": "All", "filters": [
                    { "field": "alertOwners", "operator": "HasAnyOf", "value": [ana.to_string()] }
                ] })
            ),
        )],
    )
    .await?;
    link(
        &pool,
        "AlertOnCallRuleOnCallDutyPolicy",
        ("alertOnCallRuleId", "onCallDutyPolicyId"),
        (by_owner, owned),
    )
    .await?;

    let incident = json!({
        "id": "incident-1",
        "title": "{{monitorName}} is offline",
        "incidentSeverityId": object_id(critical),
        "ownerUserIds": [object_id(eve)],
        "ownerTeamIds": [object_id(ghost)]
    });
    let alert = json!({
        "id": "alert-1",
        "title": "Slow",
        "alertSeverityId": object_id(minor),
        "ownerUserIds": [object_id(ana)]
    });
    let checkout = add_monitor(
        &pool,
        (project, offline),
        "Checkout",
        "Website",
        false,
        monitor_steps(offline, Some(incident), Some(alert)),
    )
    .await?;
    link(
        &pool,
        "MonitorLabel",
        ("monitorId", "labelId"),
        (checkout, prod),
    )
    .await?;

    let state = state_of(&pool, Arc::new(ManualClock::new(Utc::now())));
    let server = ServerSettings {
        is_billing_enabled: true,
        ..ServerSettings::default()
    };
    let monitors = read_chain_monitors(&pool, project).await?;
    assert_eq!(monitors[0].label_ids, vec![prod.to_string()]);
    let resolved = resolve_project(&pool, &state, &server, project, &monitors, None).await?;
    let events = &resolved.chains[0].criteria[0].events;
    let (incident, alert) = (&events[0], &events[1]);
    assert!(
        incident.is_private,
        "the privacy rule on its title makes it private"
    );
    assert!(!alert.is_private);
    assert_eq!(
        incident
            .policies
            .iter()
            .map(|policy| policy.name.as_str())
            .collect::<Vec<_>>(),
        vec!["Labelled"],
        "the label its label rule adds makes the on-call rule match"
    );
    assert_eq!(
        incident
            .owners_not_reached
            .iter()
            .map(|owner| (
                owner.id.clone(),
                owner.problem,
                owner.added_by,
                owner.name.clone()
            ))
            .collect::<Vec<_>>(),
        vec![
            (
                eve.to_string(),
                OwnerProblem::NotInProject,
                OwnerAddedBy::Criteria,
                String::new()
            ),
            (
                ghost.to_string(),
                OwnerProblem::TeamHasNobodyInProject,
                OwnerAddedBy::Criteria,
                "Ghost".to_string()
            ),
            (
                zed.to_string(),
                OwnerProblem::NotInProject,
                OwnerAddedBy::OwnerRule,
                String::new()
            ),
            (
                elsewhere.to_string(),
                OwnerProblem::TeamOfAnotherProject,
                OwnerAddedBy::OwnerRule,
                String::new()
            ),
        ]
    );
    assert_eq!(
        incident.owners_not_reached[2]
            .rule
            .as_ref()
            .map(|rule| rule.name.as_str()),
        Some("Payments owners")
    );
    // Whoever may read it once it is private: the project's team named, emailed or not.
    assert_eq!(incident.owner_ids.user_ids, Vec::<String>::new());
    assert_eq!(incident.owner_ids.team_ids, vec![ghost.to_string()]);
    // The alert's owner, named by its criteria, makes its on-call rule match.
    assert_eq!(alert.owner_ids.user_ids, vec![ana.to_string()]);
    assert_eq!(
        alert
            .policies
            .iter()
            .map(|policy| policy.name.as_str())
            .collect::<Vec<_>>(),
        vec!["Owned"]
    );

    // An owner rule inheriting from hosts adds nobody to what a website monitor opens: it is
    // about no host.
    add_record_rule(
        &pool,
        "AlertOwnerRule",
        project,
        "Host owners",
        &[("inheritOwnersFromHosts", "TRUE")],
    )
    .await?;
    let resolved = resolve_project(&pool, &state, &server, project, &monitors, None).await?;
    let alert = &resolved.chains[0].criteria[0].events[1];
    assert_eq!(alert.owner_ids.user_ids, vec![ana.to_string()]);
    Ok(())
}

/// A policy of `project` named `name`, with no levels.
async fn add_policy(pool: &PgPool, project: Uuid, name: &str) -> TestResult<Uuid> {
    let policy = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "projectId", "name", "slug", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, 1, NOW(), NOW())"#,
    )
    .bind(policy)
    .bind(project)
    .bind(name)
    .bind(format!("policy-{}", policy.simple()))
    .execute(pool)
    .await?;
    Ok(policy)
}

/// The names of the policies, in the order they are paged.
fn policy_names(policies: &[ou_domain_incidents::who_is_told::model::Policy]) -> Vec<&str> {
    policies.iter().map(|policy| policy.name.as_str()).collect()
}

#[tokio::test]
async fn an_alert_s_episode_and_the_incident_it_declares_page_as_their_creates_would() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Uuid::new_v4();
    exec(
        &pool,
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, 'Acme', 'acme-' || $1::text, NOW(), NOW(), 1)"#,
        &[project],
    )
    .await?;
    let (critical, incident_minor, alert_minor, offline, episode_label, prod) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    for (id, name, order) in [(critical, "Critical", 1), (incident_minor, "Minor", 2)] {
        sqlx::query(
            r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, '#dc2626', $5, 1, NOW(), NOW())"#,
        )
        .bind(id)
        .bind(project)
        .bind(name)
        .bind(format!("severity-{}", id.simple()))
        .bind(order)
        .execute(&pool)
        .await?;
    }
    exec(
        &pool,
        r#"INSERT INTO "AlertSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'minor', 'minor-' || $1::text, '#f59e0b', 1, 1, NOW(), NOW())"#,
        &[alert_minor, project],
    )
    .await?;
    exec(
        &pool,
        r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color", "priority", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Offline', 'offline-' || $1::text, '#dc2626', 3, 1, NOW(), NOW())"#,
        &[offline, project],
    )
    .await?;
    for (label, name) in [(episode_label, "episode"), (prod, "prod")] {
        sqlx::query(
            r#"INSERT INTO "Label" ("_id", "projectId", "name", "slug", "color", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, '#000000', 1, NOW(), NOW())"#,
        )
        .bind(label)
        .bind(project)
        .bind(name)
        .bind(format!("label-{}", label.simple()))
        .execute(&pool)
        .await?;
    }
    let late = add_policy(&pool, project, "Late").await?;
    let grouped = add_policy(&pool, project, "Grouped").await?;
    let episodes = add_policy(&pool, project, "Episodes").await?;
    let declared = add_policy(&pool, project, "Declared").await?;
    let incident_episodes = add_policy(&pool, project, "Incident episodes").await?;
    let monitor_episodes = add_policy(&pool, project, "Monitor episodes").await?;

    // Two alert grouping rules: the older is second by priority, so the newer groups first - it
    // groups alerts of Website monitors, its condition naming the type in another case, as the
    // grouping engine compares it (#15374).
    let everything = add_record_rule(
        &pool,
        "AlertGroupingRule",
        project,
        "Everything else",
        &[("priority", "2")],
    )
    .await?;
    link(
        &pool,
        "AlertGroupingRuleOnCallDutyPolicy",
        ("alertGroupingRuleId", "onCallDutyPolicyId"),
        (everything, late),
    )
    .await?;
    let checkout_alerts = add_record_rule(
        &pool,
        "AlertGroupingRule",
        project,
        "Checkout alerts",
        &[
            ("priority", "1"),
            (
                "criteria",
                &format!(
                    "'{}'::jsonb",
                    json!({ "schemaVersion": 1, "filterCondition": "All", "filters": [
                        { "field": "monitorType", "operator": "Equals", "value": "website" }
                    ] })
                ),
            ),
            (
                "episodeTitleTemplate",
                "'{{monitorName}}: {{alertTitle}} ({{alertSeverity}})'",
            ),
        ],
    )
    .await?;
    link(
        &pool,
        "AlertGroupingRuleOnCallDutyPolicy",
        ("alertGroupingRuleId", "onCallDutyPolicyId"),
        (checkout_alerts, grouped),
    )
    .await?;
    link(
        &pool,
        "AlertGroupingRuleEpisodeLabel",
        ("alertGroupingRuleId", "labelId"),
        (checkout_alerts, episode_label),
    )
    .await?;
    // Its episode's label rule adds prod, and an episode on-call rule pages prod episodes
    // titled after the monitor, the alert and its severity.
    let labelling = add_record_rule(&pool, "AlertEpisodeLabelRule", project, "Prod", &[]).await?;
    link(
        &pool,
        "AlertEpisodeLabelRuleEpisodeLabel",
        ("alertEpisodeLabelRuleId", "labelId"),
        (labelling, episode_label),
    )
    .await?;
    link(
        &pool,
        "AlertEpisodeLabelRuleLabelToAdd",
        ("alertEpisodeLabelRuleId", "labelId"),
        (labelling, prod),
    )
    .await?;
    let prod_episodes = add_record_rule(
        &pool,
        "AlertEpisodeOnCallRule",
        project,
        "Prod episodes",
        &[(
            "criteria",
            &format!(
                "'{}'::jsonb",
                json!({ "schemaVersion": 1, "filterCondition": "All", "filters": [
                    { "field": "episodeLabels", "operator": "HasAnyOf", "value": [prod.to_string()] },
                    { "field": "episodeTitlePattern", "operator": "Equals", "value": "Checkout: Slow (minor)" }
                ] })
            ),
        )],
    )
    .await?;
    link(
        &pool,
        "AlertEpisodeOnCallRuleOnCallDutyPolicy",
        ("alertEpisodeOnCallRuleId", "onCallDutyPolicyId"),
        (prod_episodes, episodes),
    )
    .await?;

    // An alert incident rule declares an incident from slow alerts, at the incident severity
    // named as the alert's; an incident on-call rule pages minor incidents titled "Slow".
    add_record_rule(
        &pool,
        "AlertIncidentRule",
        project,
        "Declare slow",
        &[("alertTitlePattern", "'^Slow'")],
    )
    .await?;
    let minor_slow = add_record_rule(
        &pool,
        "IncidentOnCallRule",
        project,
        "Minor slow",
        &[("incidentTitlePattern", "'^Slow$'")],
    )
    .await?;
    link(
        &pool,
        "IncidentOnCallRuleIncidentSeverity",
        ("incidentOnCallRuleId", "incidentSeverityId"),
        (minor_slow, incident_minor),
    )
    .await?;
    link(
        &pool,
        "IncidentOnCallRuleOnCallDutyPolicy",
        ("incidentOnCallRuleId", "onCallDutyPolicyId"),
        (minor_slow, declared),
    )
    .await?;
    // The declared incident's episode: named after the monitor, which the incident has from its
    // alert.
    let incident_grouping = add_record_rule(
        &pool,
        "IncidentGroupingRule",
        project,
        "Incidents",
        &[("incidentTitlePattern", "'^Slow'")],
    )
    .await?;
    link(
        &pool,
        "IncidentGroupingRuleOnCallDutyPolicy",
        ("incidentGroupingRuleId", "onCallDutyPolicyId"),
        (incident_grouping, incident_episodes),
    )
    .await?;
    let monitor_titled = add_record_rule(
        &pool,
        "IncidentEpisodeOnCallRule",
        project,
        "Monitor titled",
        &[("episodeTitlePattern", "'^Checkout$'")],
    )
    .await?;
    link(
        &pool,
        "IncidentEpisodeOnCallRuleOnCallDutyPolicy",
        ("incidentEpisodeOnCallRuleId", "onCallDutyPolicyId"),
        (monitor_titled, monitor_episodes),
    )
    .await?;

    let alert =
        json!({ "id": "alert-1", "title": "Slow", "alertSeverityId": object_id(alert_minor) });
    add_monitor(
        &pool,
        (project, offline),
        "Checkout",
        "Website",
        false,
        monitor_steps(offline, None, Some(alert)),
    )
    .await?;

    let state = state_of(&pool, Arc::new(ManualClock::new(Utc::now())));
    let server = ServerSettings {
        is_billing_enabled: true,
        ..ServerSettings::default()
    };
    let monitors = read_chain_monitors(&pool, project).await?;
    let resolved = resolve_project(&pool, &state, &server, project, &monitors, None).await?;
    let events = &resolved.chains[0].criteria[0].events;
    assert_eq!(events.len(), 1);
    let alert = &events[0];
    assert_eq!(alert.policies, Vec::new());
    // The rule first by priority groups it; its episode pages the rule's policy, then the one
    // its on-call rule matches once its label rule added prod.
    let grouping = alert.grouping_rule.as_ref().ok_or("the alert is grouped")?;
    assert_eq!(grouping.id, checkout_alerts.to_string());
    assert_eq!(
        policy_names(alert.episode_policies()),
        vec!["Grouped", "Episodes"]
    );
    assert!(alert
        .episode_policies()
        .iter()
        .all(|policy| !policy.is_named_by_criteria));
    // The incident it declares, at the severity named as the alert's, paged by its own rules
    // and grouped into an episode of its own.
    let declaration = alert
        .declares
        .as_ref()
        .ok_or("the alert declares an incident")?;
    assert_eq!(declaration.rule.name, "Declare slow");
    let incident = &declaration.incident;
    assert_eq!(incident.kind, RecordKind::Incident);
    assert!(!incident.is_private);
    assert_eq!(policy_names(&incident.policies), vec!["Declared"]);
    let incident_grouping_rule = incident
        .grouping_rule
        .as_ref()
        .ok_or("the declared incident is grouped")?;
    assert_eq!(incident_grouping_rule.id, incident_grouping.to_string());
    assert_eq!(
        policy_names(incident.episode_policies()),
        vec!["Incident episodes", "Monitor episodes"]
    );
    // Every policy they page has no levels, each said once.
    let mut paged: Vec<String> = resolved.chains[0]
        .breaks
        .iter()
        .filter(|brk| brk.kind == BreakKind::PolicyHasNoLevels)
        .filter_map(|brk| brk.policy_id.clone())
        .collect();
    paged.sort();
    let mut expected: Vec<String> = [
        grouped,
        episodes,
        declared,
        incident_episodes,
        monitor_episodes,
    ]
    .iter()
    .map(Uuid::to_string)
    .collect();
    expected.sort();
    assert_eq!(paged, expected);
    Ok(())
}

/// An alert grouping rule's monitor type holds in the chains exactly when it does in the
/// grouping engine (#15374): a condition on it, and its column.
#[test]
fn an_alert_grouping_rule_s_monitor_type_holds_in_the_chains_as_in_its_engine() {
    let monitor_id = Uuid::new_v4();
    let monitor = RuleMonitor {
        id: monitor_id.to_string(),
        name: "Checkout".to_string(),
        monitor_type: "Website".to_string(),
        ..RuleMonitor::default()
    };
    let record = DraftRecord {
        kind: RecordKind::Alert,
        title: "Slow",
        description: "",
        severity_id: "",
        label_ids: &[],
        monitor: &monitor,
        owner_ids: None,
    };
    let subject = RuleSubject {
        project_id: Uuid::new_v4(),
        record_id: Uuid::new_v4(),
        title: "Slow".to_string(),
        description: String::new(),
        severity_id: None,
        created_by_user_id: None,
        creator_team_ids: HashSet::new(),
        owning_team_ids: HashSet::new(),
        label_ids: HashSet::new(),
        monitors: vec![MonitorRuleInfo {
            id: monitor_id,
            name: "Checkout".to_string(),
            description: String::new(),
            monitor_type: "Website".to_string(),
            label_ids: HashSet::new(),
        }],
        host_ids: Vec::new(),
        k8s_cluster_ids: Vec::new(),
        docker_host_ids: Vec::new(),
        podman_host_ids: Vec::new(),
        service_ids: Vec::new(),
    };
    for (operator, value, holds) in [
        ("Equals", "website", true),
        ("Equals", "API", false),
        ("NotEquals", "Website", false),
        ("NotEquals", "API", true),
        ("Contains", "SITE", true),
        ("DoesNotContain", "site", false),
        ("StartsWith", "web", true),
        ("EndsWith", "Page", false),
        ("MatchesPattern", "^web", true),
        ("MatchesPattern", "^api$", false),
        ("DoesNotMatchPattern", "site$", false),
        ("DoesNotMatchPattern", "^api", true),
    ] {
        let criteria = json!({ "schemaVersion": 1, "filterCondition": "All", "filters": [
            { "field": "monitorType", "operator": operator, "value": value }
        ] });
        let rule = RecordRule {
            criteria: Some(criteria.clone()),
            reads_monitor_type: true,
            ..RecordRule::default()
        };
        let filter = LegacyRuleFilter {
            criteria: Some(criteria),
            ..LegacyRuleFilter::default()
        };
        let in_engine = matches_rule(&filter, &subject);
        let in_chains = rule_matches(&rule, &record);
        assert_eq!((in_chains, in_engine), (holds, holds), "{operator} {value}");
    }
    for (column, holds) in [("Website", true), (" website ", true), ("API", false)] {
        let rule = RecordRule {
            columns: RuleColumns {
                monitor_type: Some(column.to_string()),
                ..RuleColumns::default()
            },
            reads_monitor_type: true,
            ..RecordRule::default()
        };
        let filter = LegacyRuleFilter {
            monitor_type: Some(column.to_string()),
            ..LegacyRuleFilter::default()
        };
        let in_engine = matches_rule(&filter, &subject);
        let in_chains = rule_matches(&rule, &record);
        assert_eq!((in_chains, in_engine), (holds, holds), "column {column:?}");
    }
}

/// A resource of `table` of `project` named `name`, with the value its telemetry is matched on
/// (`hostIdentifier`, `clusterIdentifier`) when it has one.
async fn add_resource(
    pool: &PgPool,
    table: &str,
    project: Uuid,
    name: &str,
    identifier: Option<(&str, &str)>,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    let (column, placeholder) = match identifier {
        Some((column, _)) => (format!(r#", "{column}""#), ", $5"),
        None => (String::new(), ""),
    };
    let insert = format!(
        r#"INSERT INTO "{table}" ("_id", "projectId", "name", "slug", "version", "createdAt", "updatedAt"{column})
           VALUES ($1, $2, $3, $4, 1, NOW(), NOW(){placeholder})"#
    );
    let mut query = sqlx::query(sqlx::AssertSqlSafe(insert))
        .bind(id)
        .bind(project)
        .bind(name)
        .bind(format!("{}-{}", table.to_lowercase(), id.simple()));
    if let Some((_, value)) = identifier {
        query = query.bind(value);
    }
    query.execute(pool).await?;
    Ok(id)
}

/// A project named `name`.
async fn add_project(pool: &PgPool, name: &str) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, NOW(), NOW(), 1)"#,
    )
    .bind(id)
    .bind(name)
    .bind(format!("project-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(id)
}

/// Steps of one step holding `data`, as the Dashboard saves them.
fn steps_of(data: serde_json::Value) -> serde_json::Value {
    json!({
        "_type": "MonitorSteps",
        "value": { "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": data }] }
    })
}

/// A metric view of one query filtered by `attributes`.
fn metric_view(attributes: serde_json::Value) -> serde_json::Value {
    json!({
        "queryConfigs": [{
            "metricQueryData": { "filterData": { "metricName": "cpu", "attributes": attributes } }
        }]
    })
}

#[tokio::test]
async fn what_a_monitor_names_or_is_linked_to_is_its_project_s_rows_a_name_in_any_case(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = add_project(&pool, "Acme").await?;
    let other_project = add_project(&pool, "Other").await?;
    let offline = Uuid::new_v4();
    exec(
        &pool,
        r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color", "priority", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Offline', 'offline-' || $1::text, '#dc2626', 3, 1, NOW(), NOW())"#,
        &[offline, project],
    )
    .await?;
    let web = add_resource(
        &pool,
        "Host",
        project,
        "Web",
        Some(("hostIdentifier", "web-01")),
    )
    .await?;
    add_resource(
        &pool,
        "Host",
        other_project,
        "Web",
        Some(("hostIdentifier", "web-01")),
    )
    .await?;
    let box_host = add_resource(
        &pool,
        "Host",
        project,
        "Box",
        Some(("hostIdentifier", "box-01")),
    )
    .await?;
    let docker_box = add_resource(
        &pool,
        "DockerHost",
        project,
        "Box",
        Some(("hostIdentifier", "box-01")),
    )
    .await?;
    let cluster = add_resource(
        &pool,
        "KubernetesCluster",
        project,
        "East",
        Some(("clusterIdentifier", "prod-east")),
    )
    .await?;
    let checkout = add_resource(&pool, "Service", project, "Checkout-API", None).await?;
    add_resource(&pool, "Service", other_project, "checkout-api", None).await?;
    let payments = add_resource(&pool, "Service", project, "Payments", None).await?;
    let monitor = add_monitor(
        &pool,
        (project, offline),
        "Checkout",
        "Website",
        false,
        steps_of(json!({ "id": "step-1" })),
    )
    .await?
    .to_string();
    let resolve = |monitor_type: &'static str, data: serde_json::Value| {
        let (pool, monitor) = (pool.clone(), monitor.clone());
        async move {
            let steps = steps_of(data);
            configured_resources(&pool, project, &monitor, monitor_type, Some(&steps)).await
        }
    };

    // A host monitor's host, named in another case: the project's, not the other one's.
    let about = resolve(
        "Host",
        json!({ "hostMonitor": { "hostIdentifier": " Web-01 " } }),
    )
    .await;
    assert_eq!(about.ids(InheritSource::Hosts), [web.to_string()]);
    // A Docker monitor's host filter names its Docker host, never the Host of that name.
    let about = resolve(
        "Docker",
        json!({ "dockerMonitor": {
            "hostIdentifier": "box-01",
            "metricViewConfig": metric_view(json!({ "resource.host.name": "box-01" }))
        } }),
    )
    .await;
    assert_eq!(
        about.ids(InheritSource::DockerHosts),
        [docker_box.to_string()]
    );
    assert!(about.ids(InheritSource::Hosts).is_empty());
    assert_ne!(box_host, docker_box);
    // A step bound to a cluster renamed since names it by its name now; unbound, the old name
    // names nothing.
    let bound = json!({ "kubernetesMonitor": {
        "clusterIdentifier": "prod-old",
        "resourceId": cluster.to_string()
    } });
    let about = resolve("Kubernetes", bound).await;
    assert_eq!(
        about.ids(InheritSource::KubernetesClusters),
        [cluster.to_string()]
    );
    let unbound = json!({ "kubernetesMonitor": { "clusterIdentifier": "prod-old" } });
    assert!(resolve("Kubernetes", unbound).await.is_empty());
    // A metric filter's service, by name in any case and by id.
    let about = resolve(
        "Metrics",
        json!({ "metricMonitor": {
            "metricViewConfig": metric_view(json!({ "oneuptime.service.name": "checkout-api" })),
            "telemetryServiceIds": [object_id(payments)]
        } }),
    )
    .await;
    let mut services = about.ids(InheritSource::Services).to_vec();
    services.sort();
    let mut expected = vec![checkout.to_string(), payments.to_string()];
    expected.sort();
    assert_eq!(services, expected);
    // An id that is none names nothing. What else the filters name is linked all the same.
    let about = resolve(
        "Metrics",
        json!({ "metricMonitor": { "metricViewConfig": metric_view(json!({
            "oneuptime.service.name": "checkout-api",
            "oneuptime.host.id": "not-an-id"
        })) } }),
    )
    .await;
    assert_eq!(about.ids(InheritSource::Services), [checkout.to_string()]);
    assert!(about.ids(InheritSource::Hosts).is_empty());

    // What the monitor was linked to by hand, of the kinds a rule inherits from; and both
    // together, each once.
    let monitor_id = Uuid::parse_str(&monitor)?;
    link(
        &pool,
        "MonitorService",
        ("monitorId", "serviceId"),
        (monitor_id, payments),
    )
    .await?;
    link(
        &pool,
        "MonitorHost",
        ("monitorId", "hostId"),
        (monitor_id, web),
    )
    .await?;
    let linked = linked_resources(&pool, project, &monitor).await;
    assert_eq!(linked.ids(InheritSource::Services), [payments.to_string()]);
    assert_eq!(linked.ids(InheritSource::Hosts), [web.to_string()]);
    let host_steps = steps_of(json!({ "hostMonitor": { "hostIdentifier": "web-01" } }));
    let mut read = ResourcesRead::default();
    let about = read
        .of(&pool, project, &monitor, "Host", Some(&host_steps))
        .await;
    assert_eq!(about.ids(InheritSource::Hosts), [web.to_string()]);
    assert_eq!(about.ids(InheritSource::Services), [payments.to_string()]);
    // Read once per monitor.
    exec(&pool, r#"DELETE FROM "MonitorService""#, &[]).await?;
    let again = read
        .of(&pool, project, &monitor, "Host", Some(&host_steps))
        .await;
    assert_eq!(again, about);
    Ok(())
}

#[tokio::test]
async fn owner_and_label_rules_inherit_from_the_hosts_and_services_what_opens_is_about(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = add_project(&pool, "Acme").await?;
    let other_project = add_project(&pool, "Other").await?;
    let (critical, minor, offline, pci) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    exec(
        &pool,
        r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Critical', 'critical-' || $1::text, '#dc2626', 1, 1, NOW(), NOW())"#,
        &[critical, project],
    )
    .await?;
    exec(
        &pool,
        r#"INSERT INTO "AlertSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Minor', 'minor-' || $1::text, '#f59e0b', 1, 1, NOW(), NOW())"#,
        &[minor, project],
    )
    .await?;
    exec(
        &pool,
        r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color", "priority", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Offline', 'offline-' || $1::text, '#dc2626', 3, 1, NOW(), NOW())"#,
        &[offline, project],
    )
    .await?;
    exec(
        &pool,
        r#"INSERT INTO "Label" ("_id", "projectId", "name", "slug", "color", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'pci', 'pci-' || $1::text, '#000000', 1, NOW(), NOW())"#,
        &[pci, project],
    )
    .await?;
    // Bob owns host web-01 and the Infra team does; Ana owns the payments service, which the
    // monitor was linked to by hand and is labelled pci. Zed owns another project's web-01.
    let (ana, bob, zed) = (
        add_user(&pool, "Ana").await?,
        add_user(&pool, "Bob").await?,
        add_user(&pool, "Zed").await?,
    );
    let infra = add_team(&pool, project, "Infra").await?;
    add_member(&pool, project, infra, ana, true).await?;
    add_member(&pool, project, infra, bob, true).await?;
    let web = add_resource(
        &pool,
        "Host",
        project,
        "Web",
        Some(("hostIdentifier", "web-01")),
    )
    .await?;
    let elsewhere = add_resource(
        &pool,
        "Host",
        other_project,
        "Web",
        Some(("hostIdentifier", "web-01")),
    )
    .await?;
    let payments = add_resource(&pool, "Service", project, "Payments", None).await?;
    for (table, column, resource, owner_column, owner) in [
        ("HostOwnerUser", "hostId", web, "userId", bob),
        ("HostOwnerTeam", "hostId", web, "teamId", infra),
        ("HostOwnerUser", "hostId", elsewhere, "userId", zed),
        ("ServiceOwnerUser", "serviceId", payments, "userId", ana),
    ] {
        let resource_project = if resource == elsewhere {
            other_project
        } else {
            project
        };
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{table}" ("_id", "projectId", "{column}", "{owner_column}", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, 1, NOW(), NOW())"#
        )))
        .bind(Uuid::new_v4())
        .bind(resource_project)
        .bind(resource)
        .bind(owner)
        .execute(&pool)
        .await?;
    }
    link(
        &pool,
        "ServiceLabel",
        ("serviceId", "labelId"),
        (payments, pci),
    )
    .await?;
    let (pci_policy, ana_policy) = (
        add_policy(&pool, project, "PCI").await?,
        add_policy(&pool, project, "Ana's alerts").await?,
    );

    // An incident owner rule inherits the hosts' owners and a label rule the services' labels;
    // an on-call rule pages incidents labelled pci. An alert owner rule inherits the services'
    // owners, and an alert on-call rule pages the alerts Ana owns.
    add_record_rule(
        &pool,
        "IncidentOwnerRule",
        project,
        "Host owners",
        &[("inheritOwnersFromHosts", "TRUE")],
    )
    .await?;
    add_record_rule(
        &pool,
        "IncidentLabelRule",
        project,
        "Service labels",
        &[("inheritLabelsFromServices", "TRUE")],
    )
    .await?;
    let by_label = add_record_rule(&pool, "IncidentOnCallRule", project, "PCI", &[]).await?;
    link(
        &pool,
        "IncidentOnCallRuleIncidentLabel",
        ("incidentOnCallRuleId", "labelId"),
        (by_label, pci),
    )
    .await?;
    link(
        &pool,
        "IncidentOnCallRuleOnCallDutyPolicy",
        ("incidentOnCallRuleId", "onCallDutyPolicyId"),
        (by_label, pci_policy),
    )
    .await?;
    add_record_rule(
        &pool,
        "AlertOwnerRule",
        project,
        "Service owners",
        &[("inheritOwnersFromServices", "TRUE")],
    )
    .await?;
    let by_owner = add_record_rule(
        &pool,
        "AlertOnCallRule",
        project,
        "Ana's alerts",
        &[(
            "criteria",
            &format!(
                "'{}'::jsonb",
                json!({ "schemaVersion": 1, "filterCondition": "All", "filters": [
                    { "field": "alertOwners", "operator": "HasAnyOf", "value": [ana.to_string()] }
                ] })
            ),
        )],
    )
    .await?;
    link(
        &pool,
        "AlertOnCallRuleOnCallDutyPolicy",
        ("alertOnCallRuleId", "onCallDutyPolicyId"),
        (by_owner, ana_policy),
    )
    .await?;

    // A host monitor of web-01, named in another case, linked by hand to the payments service.
    let incident = json!({
        "id": "incident-1",
        "title": "{{monitorName}} is offline",
        "incidentSeverityId": object_id(critical)
    });
    let alert = json!({ "id": "alert-1", "title": "Slow", "alertSeverityId": object_id(minor) });
    let mut steps = monitor_steps(offline, Some(incident), Some(alert));
    steps["value"]["monitorStepsInstanceArray"][0]["value"]["hostMonitor"] =
        json!({ "hostIdentifier": "Web-01" });
    let monitor = add_monitor(&pool, (project, offline), "Web", "Host", false, steps).await?;
    link(
        &pool,
        "MonitorService",
        ("monitorId", "serviceId"),
        (monitor, payments),
    )
    .await?;

    let state = state_of(&pool, Arc::new(ManualClock::new(Utc::now())));
    let server = ServerSettings {
        is_billing_enabled: true,
        ..ServerSettings::default()
    };
    let monitors = read_chain_monitors(&pool, project).await?;
    let resolved = resolve_project(&pool, &state, &server, project, &monitors, None).await?;
    let events = &resolved.chains[0].criteria[0].events;
    let (incident, alert) = (&events[0], &events[1]);
    // The incident is owned by the host's owners - never another project's host's - and the
    // label it takes from the service makes the PCI rule page it.
    assert_eq!(incident.owner_ids.user_ids, vec![bob.to_string()]);
    assert_eq!(incident.owner_ids.team_ids, vec![infra.to_string()]);
    assert!(incident.owners_not_reached.is_empty());
    assert_eq!(policy_names(&incident.policies), vec!["PCI"]);
    // The alert is owned by the service's owner, before its on-call rules match on who owns it.
    assert_eq!(alert.owner_ids.user_ids, vec![ana.to_string()]);
    assert_eq!(policy_names(&alert.policies), vec!["Ana's alerts"]);
    Ok(())
}

/// A custom channel is somebody's way to be reached only while custom channels are active, as
/// a page reaches one only then (#15354, #15174): neither the channel paging everyone that the
/// fallback picks for somebody with no rule (Node's `getChannelsPagingEveryone`), nor one a
/// rule of theirs names.
#[tokio::test]
async fn a_custom_channel_is_told_only_while_custom_channels_are_active() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = add_project(&pool, "Acme").await?;
    let severity = Uuid::new_v4();
    exec(
        &pool,
        r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Critical', 'critical-' || $1::text, '#dc2626', 1, 1, NOW(), NOW())"#,
        &[severity, project],
    )
    .await?;
    let team = add_team(&pool, project, "Responders").await?;
    let (ana, bob) = (add_user(&pool, "Ana").await?, add_user(&pool, "Bob").await?);
    for person in [ana, bob] {
        add_member(&pool, project, team, person, true).await?;
    }
    let channel = Uuid::new_v4();
    exec(
        &pool,
        r#"INSERT INTO "CustomNotificationChannel" ("_id", "name", "transport", "webhookUrl", "secret",
               "isEnabled", "pageEveryoneByDefault", "version", "createdAt", "updatedAt")
           VALUES ($1, 'Ops Relay', 'http', 'https://relay.acme.test/page', 'relay-secret', TRUE, TRUE,
                   1, NOW(), NOW())"#,
        &[channel],
    )
    .await?;
    // Bob's rule pages him through the channel; Ana has none, so the fallback picks for her.
    exec(
        &pool,
        r#"INSERT INTO "UserNotificationRule" ("_id", "projectId", "userId", "ruleType",
               "incidentSeverityId", "customNotificationChannelId", "notifyAfterMinutes", "version",
               "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), $1, $2, 'When incident on-call policy is executed', $3, $4, 0, 1,
                   NOW(), NOW())"#,
        &[project, bob, severity, channel],
    )
    .await?;

    let now = Utc::now();
    let state = state_of(&pool, Arc::new(ManualClock::new(now)));
    for is_active in [true, false] {
        let server = ServerSettings {
            custom_channels_are_active: is_active,
            ..ServerSettings::default()
        };
        let context = read_project_context(&pool, &state, &server, project).await?;
        let mut paging = Paging::new(&pool, &state, &server, &context, now);
        for (person, is_fallback) in [(ana, true), (bob, false)] {
            let told = paging
                .resolve_person(&person.to_string(), RecordKind::Incident, severity, false)
                .await?;
            assert_eq!(
                told.channels.contains(&Channel::CustomChannel),
                is_active,
                "custom channels active: {is_active}, {told:?}"
            );
            if is_active {
                assert_eq!(told.is_fallback, is_fallback, "{told:?}");
            }
        }
    }
    Ok(())
}
