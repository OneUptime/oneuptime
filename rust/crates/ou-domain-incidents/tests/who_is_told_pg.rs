//! Whom a project's pages reach (`WhoIsToldService.resolvePaging` and what it reads), over
//! Node's tables: a policy's first and later levels as they stand right now - teams, people,
//! schedules, a person away with somebody covering, somebody who left the project - how a page
//! of a severity reaches each person - their rules, the fallback, a channel the project
//! switched off - the project's channels, and the breaks they make.

use chrono::{Duration, DurationRound, Utc};
use ou_domain_incidents::pg::{PgIncidentsStore, PgOnCallStore};
use ou_domain_incidents::state::{
    IncidentsDomainState, IncidentsSharedParts, IncidentsStore, ManualClock, OnCallStore,
    ReferenceAiDraftProvider, ReferenceTranscriptProvider, UndeliveredNotificationDispatcher,
};
use ou_domain_incidents::who_is_told::context::{read_project_context, ServerSettings};
use ou_domain_incidents::who_is_told::model::{
    get_breaks, BreakChannel, BreakKind, Channel, Channels, Criteria, EscalationLevel, Event,
    NotPagedCode, Person, PersonProblem, ProjectFacts, RecordKind, RepeatPolicy, ServerChannel,
};
use ou_domain_incidents::who_is_told::paging::{Paging, PagingRule};
use ou_domain_incidents::who_is_told::resolve::{read_chain_monitors, resolve_project};
use serde_json::json;
use sqlx::PgPool;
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

fn state_of(pool: &PgPool, clock: Arc<ManualClock>) -> Arc<IncidentsDomainState> {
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
    // Platform's accepted member, who covers for Bob, and who is on call - not Pat, who has not
    // joined, nor Eve, who left.
    assert_eq!(
        paged.people,
        vec![
            Person {
                user_id: ana.to_string(),
                name: "Ana".to_string(),
                channels: vec![Channel::Sms],
                is_fallback: false,
                is_reachable: true,
                problem: None,
            },
            Person {
                user_id: cid.to_string(),
                name: "Cid".to_string(),
                channels: vec![Channel::Email],
                is_fallback: true,
                is_reachable: true,
                problem: None,
            },
            Person {
                user_id: dee.to_string(),
                name: "Dee".to_string(),
                channels: vec![Channel::Call],
                is_fallback: false,
                is_reachable: false,
                problem: Some(PersonProblem::ChannelsOff),
            },
        ]
    );
    assert_eq!(paged.not_paged, vec![NotPagedCode::NotProjectMember]);
    assert_eq!(
        paged.later_levels,
        vec![EscalationLevel {
            order: 2,
            people: Vec::new(),
            not_paged: vec![NotPagedCode::TeamHasNoMembers],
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
    assert_eq!(office.not_paged, vec![NotPagedCode::OffHours]);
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

fn object_id(id: Uuid) -> serde_json::Value {
    json!({ "_type": "ObjectID", "value": id.to_string() })
}

/// Steps with one criteria, as the Dashboard saves them: it sets `status`, opens `incident`
/// and `alert` when given.
fn monitor_steps(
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
async fn add_monitor(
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
    let chains = resolve_project(&pool, &state, &server, project, &monitors, None).await?;
    assert_eq!(chains.len(), 1);
    let chain = &chains[0];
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
