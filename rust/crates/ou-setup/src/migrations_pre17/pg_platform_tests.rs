//! Live PostgreSQL execution tests covering all 10 Wave-5 pre-`17.0.0`
//! platform PG data migrations (`migrations_pre17/postgres_platform.rs`).

use super::postgres_platform::move_runbook_approvals_raw_json;
use super::run_pre17_data_migration;
use crate::test_support::{allow, migrated, refuse, TestResult};
use chrono::{Duration, Utc};
use ou_db_pg::testing::UnreadableRows;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

async fn seed_platform_incidents_and_oncall(
    pool: &PgPool,
    project_id: Uuid,
    user1: Uuid,
    user2: Uuid,
) -> Result<(Uuid, Uuid, Uuid, Uuid), sqlx::Error> {
    let al_sev1 = Uuid::new_v4();
    let al_sev2 = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $3, 'Crit', 'p-crit', '#ef4444', 1), ($2, 1, $3, 'Low', 'p-low', '#ffbf53', 1)"#,
    )
    .bind(al_sev1)
    .bind(al_sev2)
    .bind(project_id)
    .execute(pool)
    .await?;

    let inc_sev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev1', 'p-sev1', '#ef4444', 1)"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .execute(pool)
    .await?;

    let uemail = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserEmail" ("_id", "version", "projectId", "userId", "email", "verificationCode")
           VALUES ($1, 1, $2, $3, 'u1@plat.test', '111111')"#,
    )
    .bind(uemail)
    .bind(project_id)
    .bind(user1)
    .execute(pool)
    .await?;

    // NULL-severity episode notification rules (AlertEpisode + IncidentEpisode)
    sqlx::query(
        r#"INSERT INTO "UserNotificationRule" ("_id", "version", "projectId", "userId", "ruleType", "userEmailId", "notifyAfterMinutes")
           VALUES
             ($1, 1, $2, $3, 'When alert episode on-call policy is executed', $4, 0),
             ($5, 1, $2, $3, 'When incident episode on-call policy is executed', $4, 5)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user1)
    .bind(uemail)
    .bind(Uuid::new_v4())
    .execute(pool)
    .await?;

    // Incident states + incidents (for BackfillFirstPagedAt, PostmortemStatuses, Milestones)
    let inc_open = Uuid::new_v4();
    let inc_ack = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isAcknowledgedState")
           VALUES ($1, 1, $3, 'Open', 'p-open', '#ef4444', 1, true, false),
                  ($2, 1, $3, 'Ack', 'p-ack', '#ffbf53', 2, false, true)"#,
    )
    .bind(inc_open)
    .bind(inc_ack)
    .bind(project_id)
    .execute(pool)
    .await?;

    let inc_done = Uuid::new_v4();
    let inc_draft = Uuid::new_v4();
    let inc_none = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "postmortemNote", "showPostmortemOnStatusPage")
           VALUES
             ($1, 1, $4, 'Done', 'pm-done', $5, $6, 'Root cause written', true),
             ($2, 1, $4, 'Draft', 'pm-draft', $5, $6, 'WIP notes', false),
             ($3, 1, $4, 'None', 'pm-none', $5, $6, NULL, false)"#,
    )
    .bind(inc_done)
    .bind(inc_draft)
    .bind(inc_none)
    .bind(project_id)
    .bind(inc_open)
    .bind(inc_sev)
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "IncidentStateTimeline" ("_id", "version", "projectId", "incidentId", "incidentStateId", "createdByUserId")
           VALUES ($1, 1, $2, $3, $4, $5)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(inc_done)
    .bind(inc_ack)
    .bind(user1)
    .execute(pool)
    .await?;

    // IncidentMeasurement anchored on 'First Paged At' + OnCallDutyPolicyExecutionLog + Timeline + UserOnCallLogTimeline
    let meas_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentMeasurement" ("_id", "version", "projectId", "name", "key", "metricName", "startAnchorType", "endAnchorType")
           VALUES ($1, 1, $2, 'MTTAck', 'mttack', 'inc.mttack', 'First Paged At', 'Acknowledged At')"#,
    )
    .bind(meas_id)
    .bind(project_id)
    .execute(pool)
    .await?;

    let pol_id = Uuid::new_v4();
    let exec_log_id = Uuid::new_v4();
    let exec_tl_id = Uuid::new_v4();
    let uocl_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'PolP', 'pol-p')"#,
    )
    .bind(pol_id)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "status", "statusMessage", "userNotificationEventType")
           VALUES ($1, 1, $2, $3, 'Executed', 'Paged primary', 'Incident Created')"#,
    )
    .bind(exec_log_id)
    .bind(project_id)
    .bind(pol_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLogTimeline" (
               "_id", "version", "projectId", "onCallDutyPolicyExecutionLogId",
               "triggeredByIncidentId", "alertSentToUserId", "status", "statusMessage", "userNotificationEventType"
           ) VALUES ($1, 1, $2, $3, $4, $5, 'Notification Sent', 'Sent', 'Incident Created')"#,
    )
    .bind(exec_tl_id)
    .bind(project_id)
    .bind(exec_log_id)
    .bind(inc_done)
    .bind(user1)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserOnCallLog" (
               "_id", "version", "userId", "projectId", "onCallDutyPolicyExecutionLogId",
               "onCallDutyPolicyExecutionLogTimelineId", "status", "statusMessage", "userNotificationEventType"
           ) VALUES ($1, 1, $2, $3, $4, $5, 'Sent', 'Sent', 'Incident Created')"#,
    )
    .bind(uocl_id)
    .bind(user1)
    .bind(project_id)
    .bind(exec_log_id)
    .bind(exec_tl_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserOnCallLogTimeline" (
               "_id", "version", "userId", "projectId", "userNotificationLogId",
               "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId",
               "status", "statusMessage", "userNotificationEventType"
           ) VALUES ($1, 1, $2, $3, $4, $5, $6, 'Sent', 'Sent', 'Incident Created')"#,
    )
    .bind(Uuid::new_v4())
    .bind(user1)
    .bind(project_id)
    .bind(uocl_id)
    .bind(exec_log_id)
    .bind(exec_tl_id)
    .execute(pool)
    .await?;

    // StatusPage, Monitor, MonitorProbe, Subscriber, TelemetryUsageBilling for milestones & unsubscribe backfill
    let sp_id = Uuid::new_v4();
    let ms_id = Uuid::new_v4();
    let mon_id = Uuid::new_v4();
    let probe_id = Uuid::new_v4();
    let sub_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'SPP', 'sp-p')"#,
    )
    .bind(sp_id)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority")
           VALUES ($1, 1, $2, 'Up', 'up-p', '#22c55e', 1)"#,
    )
    .bind(ms_id)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
           VALUES ($1, 1, $2, 'MonP', 'mon-p', 'Ping', $3)"#,
    )
    .bind(mon_id)
    .bind(project_id)
    .bind(ms_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "version", "projectId", "key", "name", "slug", "probeVersion")
           VALUES ($1, 1, $2, 'k-p', 'ProbeP', 'probe-p', '1.0.0')"#,
    )
    .bind(probe_id)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorProbe" ("_id", "version", "projectId", "monitorId", "probeId", "lastPingAt")
           VALUES ($1, 1, $2, $3, $4, now())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(mon_id)
    .bind(probe_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPageResource" ("_id", "version", "projectId", "statusPageId", "displayName", "order", "monitorId")
           VALUES ($1, 1, $2, $3, 'Res', 1, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(sp_id)
    .bind(mon_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPageSubscriber" ("_id", "version", "projectId", "statusPageId", "subscriberEmail", "isSubscriptionConfirmed", "createdByUserId", "isAddedByTeam")
           VALUES ($1, 1, $2, $3, 'team@plat.test', true, $4, false)"#,
    )
    .bind(sub_id)
    .bind(project_id)
    .bind(sp_id)
    .bind(user2)
    .execute(pool)
    .await?;

    let today = Utc::now().format("%Y-%m-%d").to_string();
    for (pt, exc) in [
        ("Logs", 0.0_f64),
        ("Traces", 0.0),
        ("Metrics", 1.5),
        ("Profiles", 0.0),
    ] {
        sqlx::query(
            r#"INSERT INTO "TelemetryUsageBilling" ("_id", "version", "projectId", "day", "productType", "dataIngestedInGB", "totalCostInUSD", "primaryEntityId", "exceptionDataIngestedInGB")
               VALUES ($1, 1, $2, $3, $4, 1.0, 0.5, $5, $6)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(&today)
        .bind(pt)
        .bind(Uuid::new_v4())
        .bind(exc)
        .execute(pool)
        .await?;
    }

    Ok((inc_done, inc_draft, meas_id, sub_id))
}

#[tokio::test]
async fn pre17_platform_migrations_execute_end_to_end() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
    let project_id = Uuid::new_v4();
    let user1 = Uuid::new_v4();
    let user2 = Uuid::new_v4();
    let team_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'PlatProj', 'plat-proj')"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    for (uid, email, slug) in [
        (user1, "u1@plat.test", "u1-plat"),
        (user2, "u2@plat.test", "u2-plat"),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "email", "slug") VALUES ($1, 1, $2, $3)"#,
        )
        .bind(uid)
        .bind(email)
        .bind(slug)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'TP', 't-plat')"#,
    )
    .bind(team_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    for (uid, offset) in [(user1, 2), (user2, 1)] {
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation", "invitationAcceptedAt")
               VALUES ($1, 1, $2, $3, $4, true, $5)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(team_id)
        .bind(uid)
        .bind(Utc::now() - Duration::hours(offset))
        .execute(&pool)
        .await?;
    }

    let (inc_done, inc_draft, meas_id, sub_id) =
        seed_platform_incidents_and_oncall(&pool, project_id, user1, user2).await?;

    // IncidentCustomField + Runbook + Teams cut chat IDs
    sqlx::query(
        r#"INSERT INTO "IncidentCustomField" ("_id", "version", "projectId", "name")
           VALUES ($1, 1, $2, 'Customer Tier')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;

    let rb_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Runbook" ("_id", "version", "projectId", "name", "slug", "steps")
           VALUES ($1, 1, $2, 'Rb1', 'rb-1', $3::jsonb)"#,
    )
    .bind(rb_id)
    .bind(project_id)
    .bind(json!([
        { "id": "s1", "order": 1, "type": "Bash", "title": "First", "requireApproval": true },
        { "id": "s2", "order": 2, "type": "Bash", "title": "Second", "requireApproval": true }
    ]))
    .execute(&pool)
    .await?;

    let cut_prefix = format!("19:{}", "x".repeat(97));
    let full_chat_id = format!("{cut_prefix}@thread.v2");
    sqlx::query(
        r#"INSERT INTO "WorkspaceProjectAuthToken" ("_id", "version", "projectId", "authToken", "workspaceType", "workspaceProjectId", "miscData")
           VALUES ($1, 1, $2, 'tok', 'MicrosoftTeams', 'wp-1', $3::jsonb)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(json!({ "availableChats": { full_chat_id.clone(): { "id": full_chat_id.clone() } } }))
    .execute(&pool)
    .await?;
    let wlm_id = Uuid::new_v4();
    let wnl_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "WorkspaceLiveMessage" ("_id", "version", "projectId", "workspaceType", "messageKey", "destinationType", "channelId", "messageId")
           VALUES ($1, 1, $2, 'MicrosoftTeams', 'k1', 'Chat', $3, 'm1')"#,
    )
    .bind(wlm_id)
    .bind(project_id)
    .bind(&cut_prefix)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "WorkspaceNotificationLog" ("_id", "version", "projectId", "workspaceType", "status", "channelId")
           VALUES ($1, 1, $2, 'MicrosoftTeams', 'Success', $3)"#,
    )
    .bind(wnl_id)
    .bind(project_id)
    .bind(&cut_prefix)
    .execute(&pool)
    .await?;

    // Legacy Huntress tables: test BOTH keep-when-unmoved AND drop-when-moved!
    let huntress_id = Uuid::new_v4();
    sqlx::query(r#"CREATE TABLE IF NOT EXISTS "HuntressConnection" ("_id" uuid PRIMARY KEY, "deletedAt" timestamptz)"#)
        .execute(&pool)
        .await?;
    sqlx::query(r#"CREATE TABLE IF NOT EXISTS "HuntressIncidentReport" ("_id" uuid PRIMARY KEY)"#)
        .execute(&pool)
        .await?;
    sqlx::query(r#"INSERT INTO "HuntressConnection" ("_id") VALUES ($1)"#)
        .bind(huntress_id)
        .execute(&pool)
        .await?;

    // Unmoved Huntress connection -> tables are kept!
    run_pre17_data_migration("DropLegacyHuntressTables", &pool, "sec", None, None)
        .await
        .ok_or("expected Some")??;
    let still_there: bool =
        sqlx::query_scalar(r#"SELECT to_regclass('"HuntressConnection"') IS NOT NULL"#)
            .fetch_one(&pool)
            .await?;
    assert!(still_there);

    // Move connection to Workflow -> DropLegacyHuntressTables now drops the legacy tables!
    sqlx::query(
        r#"INSERT INTO "Workflow" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'HuntressWF', 'huntress-wf')"#,
    )
    .bind(huntress_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let migrations = [
        "RepairEpisodeNotificationRuleSeverity",
        "BackfillStatusPageSubscriberUnsubscribeColumns",
        "BackfillIncidentCustomFieldVariableKeys",
        "NormalizeListOrder",
        "DropLegacyHuntressTables",
        "BackfillFirstPagedAt",
        "AddDefaultPostmortemStatusesToExistingProjects",
        "BackfillProjectMilestones",
        "MoveRunbookApprovalsBeforeTheirSteps",
        "RestoreCutMicrosoftTeamsChatIds",
    ];
    let unreadable = UnreadableRows::beside(&pool).await?;
    for name in migrations {
        run_pre17_data_migration(name, &pool, "plat-secret", None, None)
            .await
            .ok_or("expected Some")??;
    }
    assert_eq!(unreadable.lost(&pool).await?, Vec::<String>::new());

    // Verify outcomes!
    let dropped: bool = sqlx::query_scalar(r#"SELECT to_regclass('"HuntressConnection"') IS NULL"#)
        .fetch_one(&pool)
        .await?;
    assert!(dropped);

    let active_ep_rules: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "UserNotificationRule"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
             AND ("alertSeverityId" IS NOT NULL OR "incidentSeverityId" IS NOT NULL)"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(active_ep_rules, 3); // 2 alert severities + 1 incident severity

    let sub_row = sqlx::query(
        r#"SELECT "unsubscribeToken", "isAddedByTeam" FROM "StatusPageSubscriber" WHERE "_id" = $1"#,
    )
    .bind(sub_id)
    .fetch_one(&pool)
    .await?;
    assert!(sub_row
        .try_get::<Option<String>, _>("unsubscribeToken")?
        .is_some());
    assert!(sub_row.try_get::<bool, _>("isAddedByTeam")?);

    let orders: Vec<i16> = sqlx::query_scalar(
        r#"SELECT "order" FROM "AlertSeverity" WHERE "projectId" = $1 ORDER BY "order" ASC"#,
    )
    .bind(project_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(orders, vec![1, 2]);

    let first_paged: Option<chrono::DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "firstPagedAt" FROM "Incident" WHERE "_id" = $1"#)
            .bind(inc_done)
            .fetch_one(&pool)
            .await?;
    assert!(first_paged.is_some());
    let meas_req: Option<chrono::DateTime<Utc>> = sqlx::query_scalar(
        r#"SELECT "backfillRequestedAt" FROM "IncidentMeasurement" WHERE "_id" = $1"#,
    )
    .bind(meas_id)
    .fetch_one(&pool)
    .await?;
    assert!(meas_req.is_some());

    let pm_done_name: String = sqlx::query_scalar(
        r#"SELECT s."name" FROM "Incident" i JOIN "IncidentPostmortemStatus" s ON s."_id" = i."postmortemStatusId" WHERE i."_id" = $1"#,
    )
    .bind(inc_done)
    .fetch_one(&pool)
    .await?;
    let pm_draft_name: String = sqlx::query_scalar(
        r#"SELECT s."name" FROM "Incident" i JOIN "IncidentPostmortemStatus" s ON s."_id" = i."postmortemStatusId" WHERE i."_id" = $1"#,
    )
    .bind(inc_draft)
    .fetch_one(&pool)
    .await?;
    assert_eq!(pm_done_name, "Completed");
    assert_eq!(pm_draft_name, "Draft");

    let milestones: Vec<String> = sqlx::query_scalar(
        r#"SELECT "milestone" FROM "ProjectMilestone" WHERE "projectId" = $1 ORDER BY "milestone""#,
    )
    .bind(project_id)
    .fetch_all(&pool)
    .await?;
    assert!(milestones.len() >= 10, "got milestones: {milestones:?}");

    let rb_steps: Value = sqlx::query_scalar(r#"SELECT "steps" FROM "Runbook" WHERE "_id" = $1"#)
        .bind(rb_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(rb_steps.as_array().map(Vec::len), Some(3));
    assert_eq!(rb_steps[1]["requireApprovalBeforeRunning"], json!(true));

    let restored_wlm: String =
        sqlx::query_scalar(r#"SELECT "channelId" FROM "WorkspaceLiveMessage" WHERE "_id" = $1"#)
            .bind(wlm_id)
            .fetch_one(&pool)
            .await?;
    let restored_wnl: String = sqlx::query_scalar(
        r#"SELECT "channelId" FROM "WorkspaceNotificationLog" WHERE "_id" = $1"#,
    )
    .bind(wnl_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(restored_wlm, full_chat_id);
    assert_eq!(restored_wnl, full_chat_id);

    // Re-run AddDefaultPostmortemStatusesToExistingProjects when statuses already exist (idempotent skip loop).
    run_pre17_data_migration(
        "AddDefaultPostmortemStatusesToExistingProjects",
        &pool,
        "sec",
        None,
        None,
    )
    .await
    .ok_or("expected Some")??;

    // Also cover DropLegacyHuntressTables when neither table exists anymore (idempotent).
    run_pre17_data_migration("DropLegacyHuntressTables", &pool, "sec", None, None)
        .await
        .ok_or("expected Some")??;

    // Cover DropLegacyHuntressTables when only HuntressIncidentReport exists!
    sqlx::query(r#"CREATE TABLE "HuntressIncidentReport" ("_id" uuid PRIMARY KEY)"#)
        .execute(&pool)
        .await?;
    run_pre17_data_migration("DropLegacyHuntressTables", &pool, "sec", None, None)
        .await
        .ok_or("expected Some")??;

    // Cover RepairEpisodeNotificationRuleSeverity edge cases: no active FK, project with no severities, duplicate existing rule skipped!
    let empty_proj = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'NoSev', 'no-sev')"#)
        .bind(empty_proj)
        .execute(&pool)
        .await?;
    let empty_email = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserEmail" ("_id", "version", "projectId", "userId", "email", "verificationCode")
           VALUES ($1, 1, $2, $3, 'e@nosev.test', '222222')"#,
    )
    .bind(empty_email)
    .bind(empty_proj)
    .bind(user1)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserNotificationRule" ("_id", "version", "projectId", "userId", "ruleType", "userEmailId")
           VALUES
             ($1, 1, $2, $3, 'When alert episode on-call policy is executed', NULL),
             ($4, 1, $5, $3, 'When alert episode on-call policy is executed', $6)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user1)
    .bind(Uuid::new_v4())
    .bind(empty_proj)
    .bind(empty_email)
    .execute(&pool)
    .await?;
    run_pre17_data_migration(
        "RepairEpisodeNotificationRuleSeverity",
        &pool,
        "sec",
        None,
        None,
    )
    .await
    .ok_or("expected Some")??;

    // Cover MoveRunbookApprovalsBeforeTheirSteps colliding approval-step id suffix (`-2`) + Manual next step + refusal path!
    let colliding = move_runbook_approvals_raw_json(&json!([
        { "id": "s1", "order": 1, "type": "Bash", "requireApproval": true },
        { "id": "s2", "order": 2, "type": "Manual" },
        { "id": "s3", "order": 3, "type": "Bash", "requireApproval": true },
        { "id": "s3-approval", "order": 0, "type": "Manual" }
    ]));
    assert!(colliding
        .as_ref()
        .and_then(Value::as_array)
        .is_some_and(|arr| arr.iter().any(|s| s["id"] == json!("s3-approval-2"))));

    // Refusal paths for Runbook & WorkspaceLiveMessage & NormalizeListOrder
    sqlx::query(
        r#"INSERT INTO "Runbook" ("_id", "version", "projectId", "name", "slug", "steps")
           VALUES ($1, 1, $2, 'RbFail', 'rb-fail', '[{"id":"a","order":1,"type":"Bash","requireApproval":true}]'::jsonb)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;
    for (table, op, migration) in [
        ("Runbook", "UPDATE", "MoveRunbookApprovalsBeforeTheirSteps"),
        (
            "WorkspaceLiveMessage",
            "UPDATE",
            "RestoreCutMicrosoftTeamsChatIds",
        ),
        ("AlertSeverity", "UPDATE", "NormalizeListOrder"),
    ] {
        if table == "AlertSeverity" {
            sqlx::query(r#"UPDATE "AlertSeverity" SET "order" = 1 WHERE "projectId" = $1"#)
                .bind(project_id)
                .execute(&pool)
                .await?;
        }
        refuse(&pool, table, op).await?;
        run_pre17_data_migration(migration, &pool, "sec", None, None)
            .await
            .ok_or("expected Some")??;
        allow(&pool, table, op).await?;
    }

    // Cover MoveRunbookApprovalsBeforeTheirSteps when last step has no id ("approval-after-last-step")
    let no_id = move_runbook_approvals_raw_json(&json!([
        { "order": 1, "type": "Bash", "requireApproval": true }
    ]));
    assert!(no_id
        .as_ref()
        .and_then(Value::as_array)
        .is_some_and(|arr| arr
            .iter()
            .any(|s| s["id"] == json!("approval-after-last-step"))));

    // Cover BackfillFirstPagedAt on Alert + AlertMeasurement requeue
    let al_st = Uuid::new_v4();
    let al_sev: Uuid =
        sqlx::query_scalar(r#"SELECT "_id" FROM "AlertSeverity" WHERE "projectId" = $1 LIMIT 1"#)
            .bind(project_id)
            .fetch_one(&pool)
            .await?;
    let al_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order")
           VALUES ($1, 1, $2, 'Open', '#ef4444', 1)"#,
    )
    .bind(al_st)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId")
           VALUES ($1, 1, $2, 'AlP', $3, $4)"#,
    )
    .bind(al_id)
    .bind(project_id)
    .bind(al_st)
    .bind(al_sev)
    .execute(&pool)
    .await?;
    let exec_log_id: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "OnCallDutyPolicyExecutionLog" WHERE "projectId" = $1 LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLogTimeline" (
               "_id", "version", "projectId", "onCallDutyPolicyExecutionLogId",
               "triggeredByAlertId", "alertSentToUserId", "status", "statusMessage", "userNotificationEventType"
           ) VALUES ($1, 1, $2, $3, $4, $5, 'Passed On', 'Passed', 'Alert Created')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(exec_log_id)
    .bind(al_id)
    .bind(user1)
    .execute(&pool)
    .await?;
    run_pre17_data_migration("BackfillFirstPagedAt", &pool, "sec", None, None)
        .await
        .ok_or("expected Some")??;

    Ok(())
}
