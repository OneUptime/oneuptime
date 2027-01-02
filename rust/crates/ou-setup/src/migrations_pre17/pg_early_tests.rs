//! Live PostgreSQL execution tests covering all 32 early pre-`17.0.0` PG data
//! migrations (`migrations_pre17/postgres_early.rs`) plus noop & domain runner
//! dispatch (`migrations_pre17/mod.rs`).

use super::postgres_early::next_subscriber_notification_before_event;
use super::{
    run_pre17_data_migration, DOMAIN_DATA_MIGRATIONS_PRE17, NOOP_OR_BASELINE_MIGRATIONS_PRE17,
};
use crate::migrations_17x::{DomainDataMigrationRunner, DomainMigrationFuture};
use crate::test_support::{allow, migrated, refuse, TestResult};
use chrono::{Duration, TimeZone, Utc};
use ou_db_pg::testing::UnreadableRows;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

#[derive(Debug)]
struct OkDomainRunner;

impl DomainDataMigrationRunner for OkDomainRunner {
    fn run_domain_migration<'a>(&'a self, _name: &'a str) -> DomainMigrationFuture<'a> {
        Box::pin(async { Ok(()) })
    }
}

async fn seed_early_project_and_users(
    pool: &PgPool,
) -> Result<(Uuid, Uuid, Uuid, Uuid), sqlx::Error> {
    let project_id = Uuid::new_v4();
    let owner_id = Uuid::new_v4();
    let blocked_id = Uuid::new_v4();
    let allow_team = Uuid::new_v4();
    let block_team = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'EarlyProj', 'early-proj')"#,
    )
    .bind(project_id)
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "slug", "name", "companyName", "companyPhoneNumber", "isEmailVerified")
           VALUES
             ($1, 1, 'owner@early.test', 'owner-early', 'Alice Owner', 'Acme', '+15551234567', true),
             ($2, 1, 'blocked@early.test', 'blocked-early', 'Bob Blocked', 'Acme', NULL, true)"#,
    )
    .bind(owner_id)
    .bind(blocked_id)
    .execute(pool)
    .await?;

    for (tid, name, slug) in [
        (allow_team, "Owners", "owners-early"),
        (block_team, "Blocked", "blocked-early"),
    ] {
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(tid)
        .bind(project_id)
        .bind(name)
        .bind(slug)
        .execute(pool)
        .await?;
    }

    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "isBlockPermission")
           VALUES
             ($1, 1, $2, $3, 'ProjectOwner', false),
             ($4, 1, $2, $5, 'ProjectOwner', true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(allow_team)
    .bind(Uuid::new_v4())
    .bind(block_team)
    .execute(pool)
    .await?;

    // blocked_id joined earlier, but is in block_team -> skipped; owner_id wins!
    let t_earlier = Utc::now() - Duration::hours(2);
    let t_later = Utc::now() - Duration::hours(1);
    for (uid, tid, created) in [
        (blocked_id, allow_team, t_earlier),
        (blocked_id, block_team, t_earlier),
        (owner_id, allow_team, t_later),
    ] {
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt")
               VALUES ($1, 1, $2, $3, $4, true, $5)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(tid)
        .bind(uid)
        .bind(created)
        .execute(pool)
        .await?;
    }

    Ok((project_id, owner_id, allow_team, blocked_id))
}

async fn seed_early_monitors_timelines_and_status_page(
    pool: &PgPool,
    project_id: Uuid,
    owner_id: Uuid,
) -> Result<(Uuid, Uuid, Uuid, Uuid), sqlx::Error> {
    let now = Utc::now();
    let t1 = now - Duration::hours(3);
    let t2 = now - Duration::hours(1);

    let ms_up = Uuid::new_v4();
    let ms_down = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState")
           VALUES
             ($1, 1, $3, 'Op', 'op-e', '#22c55e', 1, true),
             ($2, 1, $3, 'Down', 'down-e', '#ef4444', 2, false)"#,
    )
    .bind(ms_up)
    .bind(ms_down)
    .bind(project_id)
    .execute(pool)
    .await?;

    let mon_inc = Uuid::new_v4();
    let probe_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
           VALUES ($1, 1, $2, 'IncReq', 'inc-req', 'Incoming Request', $3)"#,
    )
    .bind(mon_inc)
    .bind(project_id)
    .bind(ms_up)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "version", "projectId", "key", "name", "slug", "probeVersion")
           VALUES ($1, 1, $2, 'k-e', 'ProbeE', 'probe-e', '1.0.0')"#,
    )
    .bind(probe_id)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorProbe" ("_id", "version", "projectId", "monitorId", "probeId")
           VALUES ($1, 1, $2, $3, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(mon_inc)
    .bind(probe_id)
    .execute(pool)
    .await?;

    // Two MonitorStatusTimeline rows without startsAt/endsAt
    for (st, created) in [(ms_up, t1), (ms_down, t2)] {
        sqlx::query(
            r#"INSERT INTO "MonitorStatusTimeline" ("_id", "version", "projectId", "monitorId", "monitorStatusId", "createdAt")
               VALUES ($1, 1, $2, $3, $4, $5)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(mon_inc)
        .bind(st)
        .bind(created)
        .execute(pool)
        .await?;
    }

    // ScheduledMaintenance states (without Ended) + event + timelines + public note
    let sm_sched = Uuid::new_v4();
    let sm_resolved = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isScheduledState", "isResolvedState")
           VALUES
             ($1, 1, $3, 'Scheduled', 'sm-sched', '#000', 1, true, false),
             ($2, 1, $3, 'Completed', 'sm-comp', '#2ab57d', 2, false, true)"#,
    )
    .bind(sm_sched)
    .bind(sm_resolved)
    .bind(project_id)
    .execute(pool)
    .await?;

    let sm_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenance" (
               "_id", "version", "projectId", "title", "slug",
               "currentScheduledMaintenanceStateId", "startsAt", "endsAt",
               "sendSubscriberNotificationsOnBeforeTheEvent"
           ) VALUES ($1, 1, $2, 'Upgrade', 'upg-e', $3, $4, $5, $6::jsonb)"#,
    )
    .bind(sm_id)
    .bind(project_id)
    .bind(sm_sched)
    .bind(now + Duration::days(3))
    .bind(now + Duration::days(4))
    .bind(json!([
        { "_type": "Recurring", "value": { "intervalType": "Day", "intervalCount": 1 } },
        { "_type": "Recurring", "value": { "intervalType": "Hour", "intervalCount": 2 } }
    ]))
    .execute(pool)
    .await?;
    for (st, created) in [(sm_sched, t1), (sm_resolved, t2)] {
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceStateTimeline" ("_id", "version", "projectId", "scheduledMaintenanceId", "scheduledMaintenanceStateId", "createdAt")
               VALUES ($1, 1, $2, $3, $4, $5)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(sm_id)
        .bind(st)
        .bind(created)
        .execute(pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenancePublicNote" ("_id", "version", "projectId", "scheduledMaintenanceId", "note")
           VALUES ($1, 1, $2, $3, 'Note')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(sm_id)
    .execute(pool)
    .await?;

    // Incident + states + timelines + public note
    let inc_s1 = Uuid::new_v4();
    let inc_s2 = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $3, 'Inv', 'inc-inv', '#ef4444', 1), ($2, 1, $3, 'Res', 'inc-res', '#22c55e', 2)"#,
    )
    .bind(inc_s1)
    .bind(inc_s2)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev1', 'sev1-e', '#ef4444', 1)"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .execute(pool)
    .await?;
    let inc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId")
           VALUES ($1, 1, $2, 'Outage', 'outage-e', $3, $4)"#,
    )
    .bind(inc_id)
    .bind(project_id)
    .bind(inc_s1)
    .bind(inc_sev)
    .execute(pool)
    .await?;
    for (st, created) in [(inc_s1, t1), (inc_s2, t2)] {
        sqlx::query(
            r#"INSERT INTO "IncidentStateTimeline" ("_id", "version", "projectId", "incidentId", "incidentStateId", "createdAt")
               VALUES ($1, 1, $2, $3, $4, $5)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(inc_id)
        .bind(st)
        .bind(created)
        .execute(pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "IncidentPublicNote" ("_id", "version", "projectId", "incidentId", "note")
           VALUES ($1, 1, $2, $3, 'Public update')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(inc_id)
    .execute(pool)
    .await?;

    // StatusPage + Subscriber + Domain + StatusPageDomain
    let sp_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug", "pageTitle")
           VALUES ($1, 1, $2, 'MainSP', 'main-sp-e', 'Acme Status')"#,
    )
    .bind(sp_id)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPageSubscriber" ("_id", "version", "projectId", "statusPageId", "subscriberEmail", "isSubscriptionConfirmed")
           VALUES ($1, 1, $2, $3, 'sub@example.com', false)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(sp_id)
    .execute(pool)
    .await?;
    let dom_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Domain" ("_id", "version", "projectId", "domain", "slug", "domainVerificationText")
           VALUES ($1, 1, $2, 'UPPER.Example.COM', 'upper-ex', 'v1'),
                  ($3, 1, $2, 'not_a_valid_domain', 'bad-dom', 'v2')"#,
    )
    .bind(dom_id)
    .bind(project_id)
    .bind(Uuid::new_v4())
    .execute(pool)
    .await?;
    let sp_dom_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPageDomain" ("_id", "version", "projectId", "domainId", "statusPageId", "subdomain", "fullDomain", "cnameVerificationToken")
           VALUES ($1, 1, $2, $3, $4, 'STATUS', 'STATUS.UPPER.Example.COM', 'c1'),
                  ($5, 1, $2, $3, $4, '@', 'UPPER.Example.COM', 'c2')"#,
    )
    .bind(sp_dom_id)
    .bind(project_id)
    .bind(dom_id)
    .bind(sp_id)
    .bind(Uuid::new_v4())
    .execute(pool)
    .await?;

    // Service + UserNotificationRule + On-call escalation (user, team, schedule) + Alert
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "serviceLanguage")
           VALUES ($1, 1, $2, 'ApiSvc', 'api-svc-e', 'Rust')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserNotificationRule" ("_id", "version", "projectId", "userId", "ruleType")
           VALUES ($1, 1, $2, $3, 'When incident is created during on call')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(owner_id)
    .execute(pool)
    .await?;

    Ok((mon_inc, sp_id, dom_id, sp_dom_id))
}

#[tokio::test]
async fn pre17_early_pg_migrations_and_noop_domain_dispatch_execute_end_to_end() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(migrated().await?);

    // Unknown returns None; noop returns Some(Ok(())); domain runner checks None vs Some.
    assert!(
        run_pre17_data_migration("UnknownPre17", &pool, "sec", None, None)
            .await
            .is_none()
    );
    run_pre17_data_migration(
        NOOP_OR_BASELINE_MIGRATIONS_PRE17[0],
        &pool,
        "sec",
        None,
        None,
    )
    .await
    .ok_or("expected Some")??;
    assert!(
        run_pre17_data_migration(DOMAIN_DATA_MIGRATIONS_PRE17[0], &pool, "sec", None, None)
            .await
            .ok_or("expected Some")?
            .is_err()
    );
    run_pre17_data_migration(
        DOMAIN_DATA_MIGRATIONS_PRE17[0],
        &pool,
        "sec",
        None,
        Some(&OkDomainRunner),
    )
    .await
    .ok_or("expected Some")??;

    // Ensure GlobalConfig starts clean so AddDefaultGlobalConfig & AddInstanceIdToGlobalConfig run.
    sqlx::query(r#"DELETE FROM "GlobalConfig""#)
        .execute(&pool)
        .await?;

    let (project_id, owner_id, allow_team, _blocked_id) =
        seed_early_project_and_users(&pool).await?;
    let (mon_inc, sp_id, dom_id, sp_dom_id) =
        seed_early_monitors_timelines_and_status_page(&pool, project_id, owner_id).await?;

    // Seed on-call policy + escalation rule (user, team, schedule) for StartOnCallUserTimeLog
    let pol_id = Uuid::new_v4();
    let esc_id = Uuid::new_v4();
    let sched_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'PolE', 'pol-e')"#,
    )
    .bind(pol_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "version", "projectId", "onCallDutyPolicyId", "name", "order")
           VALUES ($1, 1, $2, $3, 'Esc1', 1)"#,
    )
    .bind(esc_id)
    .bind(project_id)
    .bind(pol_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "version", "projectId", "name", "slug", "currentUserIdOnRoster")
           VALUES ($1, 1, $2, 'SchedE', 'sched-e', $3)"#,
    )
    .bind(sched_id)
    .bind(project_id)
    .bind(owner_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRuleUser" ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "userId")
           VALUES ($1, 1, $2, $3, $4, $5)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(pol_id)
    .bind(esc_id)
    .bind(owner_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRuleTeam" ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "teamId")
           VALUES ($1, 1, $2, $3, $4, $5)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(pol_id)
    .bind(esc_id)
    .bind(allow_team)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRuleSchedule" ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyScheduleId")
           VALUES ($1, 1, $2, $3, $4, $5)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(pol_id)
    .bind(esc_id)
    .bind(sched_id)
    .execute(&pool)
    .await?;

    let early_migrations = [
        "AddOwnerInfoToProjects",
        "MigrateDefaultUserNotificationSetting",
        "AddMonitoringDatesToMonitor",
        "AddEndedState",
        "AddDefaultGlobalConfig",
        "AddPostedAtToPublicNotes",
        "AddDowntimeMonitorStatusToStatusPage",
        "AddEndDateToMonitorStatusTimeline",
        "AddEndDateToScheduledEventsStateTimeline",
        "AddEndDateToIncidentStateTimeline",
        "AddStartDateToIncidentStateTimeline",
        "AddStartDateToMonitorStatusTimeline",
        "AddStartDateToScheduledEventsStateTimeline",
        "AddSecretKeyToIncomingRequestMonitor",
        "AddTelemetryServiceColor",
        "AddEndDateToMonitorStatusTimelineWhereEndDateIsMissing",
        "MigrateServiceLanguageToTechStack",
        "AddDefaultAlertSeverityAndStateToExistingProjects",
        "RefreshDefaultUserNotificationSetting",
        "AddIsSubscriptionConfirmedToSubscribers",
        "AddIncidentNumber",
        "RenameRuleTypeInUserNotificationRule",
        "AddSubscriberFooterTextToStatusPage",
        "AddAlertNumber",
        "AddScheduledMaintenanceNumber",
        "UpdateRemiderDateInScheduledEvent",
        "StartOnCallUserTimeLog",
        "LowercaseDomains",
        "AddDefaultIncidentRolesToExistingProjects",
    ];
    let unreadable = UnreadableRows::beside(&pool).await?;
    for name in early_migrations {
        run_pre17_data_migration(name, &pool, "test-secret", None, None)
            .await
            .ok_or("expected Some")??;
    }
    assert_eq!(unreadable.lost(&pool).await?, Vec::<String>::new());

    // Add an Observer role without icon + null out GlobalConfig.instanceId so the final 3 early migrations fire!
    sqlx::query(
        r#"INSERT INTO "IncidentRole" ("_id", "version", "projectId", "name", "slug", "color", "canAssignMultipleUsers", "isPrimaryRole")
           VALUES ($1, 1, $2, 'Observer', 'observer-e', '#6b7280', false, false)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(r#"UPDATE "GlobalConfig" SET "instanceId" = NULL WHERE "_id" = $1"#)
        .bind(Uuid::nil())
        .execute(&pool)
        .await?;

    for name in [
        "AddDefaultIconsToIncidentRoles",
        "UpdateObserverRoleToAllowMultipleUsers",
        "AddInstanceIdToGlobalConfig",
    ] {
        run_pre17_data_migration(name, &pool, "test-secret", None, None)
            .await
            .ok_or("expected Some")??;
    }

    // Verify key assertions across the 32 migrations.
    let owner_email: Option<String> =
        sqlx::query_scalar(r#"SELECT "createdOwnerEmail" FROM "Project" WHERE "_id" = $1"#)
            .bind(project_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(owner_email.as_deref(), Some("owner@early.test"));

    let ended_exists: bool = sqlx::query_scalar(
        r#"SELECT EXISTS(SELECT 1 FROM "ScheduledMaintenanceState" WHERE "projectId" = $1 AND "isEndedState" = true)"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert!(ended_exists);

    let secret_key: Option<String> =
        sqlx::query_scalar(r#"SELECT "incomingRequestSecretKey" FROM "Monitor" WHERE "_id" = $1"#)
            .bind(mon_inc)
            .fetch_one(&pool)
            .await?;
    assert!(secret_key.is_some());

    // The first releases' kind of rule is the one that is paged by now.
    let kinds: Vec<String> = sqlx::query_scalar(
        r#"SELECT "ruleType" FROM "UserNotificationRule" WHERE "projectId" = $1"#,
    )
    .bind(project_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(kinds, ["When incident on-call policy is executed"]);

    let footer: Option<String> = sqlx::query_scalar(
        r#"SELECT "subscriberEmailNotificationFooterText" FROM "StatusPage" WHERE "_id" = $1"#,
    )
    .bind(sp_id)
    .fetch_one(&pool)
    .await?;
    assert!(footer.as_deref().is_some_and(|s| s.contains("Acme Status")));

    let domain: String = sqlx::query_scalar(r#"SELECT "domain" FROM "Domain" WHERE "_id" = $1"#)
        .bind(dom_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(domain, "upper.example.com");

    let sp_row =
        sqlx::query(r#"SELECT "subdomain", "fullDomain" FROM "StatusPageDomain" WHERE "_id" = $1"#)
            .bind(sp_dom_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(sp_row.try_get::<String, _>("subdomain")?, "status");
    assert_eq!(
        sp_row.try_get::<String, _>("fullDomain")?,
        "status.upper.example.com"
    );

    let tech_stack: Option<Value> =
        sqlx::query_scalar(r#"SELECT "techStack" FROM "Service" WHERE "projectId" = $1"#)
            .bind(project_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(tech_stack, Some(json!(["Rust"])));

    let timelogs: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "OnCallDutyPolicyTimeLog" WHERE "projectId" = $1"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert!(timelogs >= 3);

    let observer_multi: bool = sqlx::query_scalar(
        r#"SELECT "canAssignMultipleUsers" FROM "IncidentRole" WHERE "projectId" = $1 AND "name" = 'Observer'"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert!(observer_multi);

    let instance_id: Option<Uuid> =
        sqlx::query_scalar(r#"SELECT "instanceId" FROM "GlobalConfig" WHERE "_id" = $1"#)
            .bind(Uuid::nil())
            .fetch_one(&pool)
            .await?;
    assert!(instance_id.is_some());

    // Cover Week/Month/Year/invalid interval types in next_subscriber_notification_before_event.
    let now = Utc
        .with_ymd_and_hms(2026, 1, 1, 10, 0, 0)
        .single()
        .ok_or("invalid now")?;
    let far = Utc
        .with_ymd_and_hms(2028, 6, 15, 10, 0, 0)
        .single()
        .ok_or("invalid far")?;
    for (unit, count) in [
        ("Week", json!(2)),
        ("Month", json!(3)),
        ("Year", json!(1)),
        ("Hour", json!(0)),
        ("Unknown", json!(1)),
    ] {
        let _ = next_subscriber_notification_before_event(
            far,
            Some(&json!([{"intervalType": unit, "intervalCount": count}])),
            now,
        );
    }

    // Cover invalid subdomain + already-lowercase skip + refusal error logging in LowercaseDomains & UpdateRemiderDateInScheduledEvent.
    sqlx::query(
        r#"INSERT INTO "StatusPageDomain" ("_id", "version", "projectId", "domainId", "statusPageId", "subdomain", "fullDomain", "cnameVerificationToken")
           VALUES ($1, 1, $2, $3, $4, '-bad-sub', 'BAD.EXAMPLE.COM', 'c3')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(dom_id)
    .bind(sp_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Domain" ("_id", "version", "projectId", "domain", "slug", "domainVerificationText")
           VALUES ($1, 1, $2, 'MIXED.Test.COM', 'mixed-t', 'v3')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;
    refuse(&pool, "Domain", "UPDATE").await?;
    refuse(&pool, "StatusPageDomain", "UPDATE").await?;
    refuse(&pool, "ScheduledMaintenance", "UPDATE").await?;
    run_pre17_data_migration("LowercaseDomains", &pool, "test-secret", None, None)
        .await
        .ok_or("expected Some")??;
    run_pre17_data_migration(
        "UpdateRemiderDateInScheduledEvent",
        &pool,
        "test-secret",
        None,
        None,
    )
    .await
    .ok_or("expected Some")??;
    allow(&pool, "Domain", "UPDATE").await?;
    allow(&pool, "StatusPageDomain", "UPDATE").await?;
    allow(&pool, "ScheduledMaintenance", "UPDATE").await?;

    // Idempotent second run skips AddEndedState when Ended already exists.
    run_pre17_data_migration("AddEndedState", &pool, "test-secret", None, None)
        .await
        .ok_or("expected Some")??;

    Ok(())
}
