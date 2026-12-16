//! Adding a custom channel to everybody's on-call rules: Node's
//! `ee/Server/CustomNotificationChannels/AddCustomChannelToEveryonesRules.ts`, run by the
//! `OnCallDutyPolicy:AddCustomChannelToEveryonesRules` job (#14512).
//!
//! A channel that pages everyone (`CustomNotificationChannel.pageEveryoneByDefault`) is in
//! everybody's default rules, in every project: the rules a verified method gets, for every
//! severity (Node's `UserNotificationRuleService.addDefaultNotificationRulesForVerifiedMethod`,
//! which for a custom channel never reads the project's default paging ladder: every rule pages
//! at once). This adds it for everybody who was a member when it started paging everyone.
//!
//! Its work is every channel that is on, pages everyone and has not been added yet
//! (`addedToEveryonesRulesAt` empty), so a run stopped part way is taken up by the next, and a
//! channel done is never swept again: somebody who removed it from their rules afterwards keeps
//! it removed. Every write is guarded by what already exists - a rule for that person, channel,
//! type and severity is never written twice.

use chrono::{DateTime, Utc};
use sqlx::PgPool;
use std::collections::HashSet;
use uuid::Uuid;

/// The job's name, as Node's `ADD_CUSTOM_CHANNEL_TO_EVERYONES_RULES_JOB_NAME` has it.
pub const ADD_CUSTOM_CHANNEL_TO_EVERYONES_RULES_JOB: &str =
    "OnCallDutyPolicy:AddCustomChannelToEveryonesRules";

/// Members read at a time (Node's `PAGE_SIZE`, `LIMIT_PER_PROJECT`).
pub const MEMBERS_PER_PAGE: i64 = 10_000;

/// Who a rule was written by: OneUptime itself, as the default rules a verified method gets.
const SYSTEM_ACTOR: &str = "System";

/// The rule types a default rule is written for, per severity, with the severity column each is
/// scoped by (Node's `ON_CALL_EXECUTED_*` rule types).
const SEVERITY_SCOPED_RULES: [(&str, Severity); 4] = [
    (
        "When incident on-call policy is executed",
        Severity::Incident,
    ),
    ("When alert on-call policy is executed", Severity::Alert),
    (
        "When alert episode on-call policy is executed",
        Severity::Alert,
    ),
    (
        "When incident episode on-call policy is executed",
        Severity::Incident,
    ),
];

/// The rules about the person's own shift: no severity, one each.
const SHIFT_RULES: [&str; 2] = ["When user goes on call", "When user goes off call"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Severity {
    Incident,
    Alert,
}

/// How a run went.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CustomChannelRulesRun {
    /// The channels added to everybody's rules, and marked done.
    pub finished: u64,
    /// The channels that failed: logged, and left to the next run.
    pub failed: u64,
    /// The first of their errors.
    pub first_error: Option<String>,
}

/// Adds every channel still to do to everybody's rules, and marks each one done (Node's
/// `AddCustomChannelToEveryonesRules.run`). One channel that fails is logged and left to the
/// next run; the others carry on.
pub async fn add_custom_channels_to_everyones_rules(
    pool: &PgPool,
    now: DateTime<Utc>,
) -> Result<CustomChannelRulesRun, sqlx::Error> {
    add_custom_channels_to_everyones_rules_paged(pool, now, MEMBERS_PER_PAGE).await
}

/// [`add_custom_channels_to_everyones_rules`], reading `page_size` members at a time.
pub async fn add_custom_channels_to_everyones_rules_paged(
    pool: &PgPool,
    now: DateTime<Utc>,
    page_size: i64,
) -> Result<CustomChannelRulesRun, sqlx::Error> {
    let channels: Vec<(Uuid, String)> = sqlx::query_as(
        r#"SELECT _id, COALESCE(name, '') FROM "CustomNotificationChannel"
           WHERE "isEnabled" = true
             AND "pageEveryoneByDefault" = true
             AND "addedToEveryonesRulesAt" IS NULL
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC, _id ASC"#,
    )
    .fetch_all(pool)
    .await?;

    let mut run = CustomChannelRulesRun::default();
    for (channel_id, name) in channels {
        let added = async {
            add_custom_channel_to_everyones_rules(pool, channel_id, page_size).await?;
            sqlx::query(
                r#"UPDATE "CustomNotificationChannel"
                   SET "addedToEveryonesRulesAt" = $2
                   WHERE _id = $1"#,
            )
            .bind(channel_id)
            .bind(now)
            .execute(pool)
            .await?;
            Ok::<(), sqlx::Error>(())
        }
        .await;
        match added {
            Ok(()) => run.finished += 1,
            Err(err) => {
                tracing::error!(
                    "Could not add the custom channel {channel_id} ({name}) to everyone's on-call rules. The next run tries again: {err}"
                );
                run.failed += 1;
                run.first_error.get_or_insert_with(|| err.to_string());
            }
        }
    }
    Ok(run)
}

/// Adds one channel to the default rules of every accepted member of every project (Node's
/// `addToEveryonesRules`). A person on several teams of one project is one member of it, so each
/// (project, person) pair is done once. Returns how many pairs it went through.
pub async fn add_custom_channel_to_everyones_rules(
    pool: &PgPool,
    channel_id: Uuid,
    page_size: i64,
) -> Result<u64, sqlx::Error> {
    let mut done: HashSet<(Uuid, Uuid)> = HashSet::new();
    let mut after: Option<Uuid> = None;
    loop {
        let members: Vec<(Uuid, Option<Uuid>, Option<Uuid>)> = sqlx::query_as(
            r#"SELECT _id, "projectId", "userId" FROM "TeamMember"
               WHERE "hasAcceptedInvitation" = true
                 AND "deletedAt" IS NULL
                 AND ($1::uuid IS NULL OR _id > $1)
               ORDER BY _id ASC
               LIMIT $2"#,
        )
        .bind(after)
        .bind(page_size.max(1))
        .fetch_all(pool)
        .await?;
        for (_, project_id, user_id) in &members {
            let (Some(project_id), Some(user_id)) = (*project_id, *user_id) else {
                continue;
            };
            if done.insert((project_id, user_id)) {
                add_default_custom_channel_rules(pool, project_id, user_id, channel_id).await?;
            }
        }
        if i64::try_from(members.len()).unwrap_or(i64::MAX) < page_size.max(1) {
            break;
        }
        after = members.last().map(|(id, _, _)| *id);
    }
    Ok(u64::try_from(done.len()).unwrap_or(u64::MAX))
}

/// The default rules a custom channel gets for one person in one project (Node's
/// `addDefaultNotificationRulesForVerifiedMethod` for a `customNotificationChannelId`): a rule
/// that pages at once for each incident and alert severity of the project - an incident and an
/// incident episode rule per incident severity, an alert and an alert episode rule per alert
/// severity - and the two rules about the person's shift. A rule the person already has for
/// the channel, type and severity is kept as it is. Returns how many it wrote.
pub async fn add_default_custom_channel_rules(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
    channel_id: Uuid,
) -> Result<u32, sqlx::Error> {
    let incident_severities: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT _id FROM "IncidentSeverity"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC, _id ASC"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    let alert_severities: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT _id FROM "AlertSeverity"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC, _id ASC"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;

    let mut written = 0u32;
    for (rule_type, severity) in SEVERITY_SCOPED_RULES {
        let severities = match severity {
            Severity::Incident => &incident_severities,
            Severity::Alert => &alert_severities,
        };
        for &severity_id in severities {
            let (incident_severity, alert_severity) = match severity {
                Severity::Incident => (Some(severity_id), None),
                Severity::Alert => (None, Some(severity_id)),
            };
            if write_rule_unless_kept(
                pool,
                project_id,
                user_id,
                channel_id,
                rule_type,
                incident_severity,
                alert_severity,
            )
            .await?
            {
                written += 1;
            }
        }
    }
    for rule_type in SHIFT_RULES {
        if write_rule_unless_kept(
            pool, project_id, user_id, channel_id, rule_type, None, None,
        )
        .await?
        {
            written += 1;
        }
    }
    Ok(written)
}

/// Writes the rule, paging at once, unless the person has one for the channel, type and
/// severity already. Whether it wrote it.
async fn write_rule_unless_kept(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
    channel_id: Uuid,
    rule_type: &str,
    incident_severity: Option<Uuid>,
    alert_severity: Option<Uuid>,
) -> Result<bool, sqlx::Error> {
    let kept: bool = sqlx::query_scalar(
        r#"SELECT EXISTS (
             SELECT 1 FROM "UserNotificationRule"
             WHERE "projectId" = $1 AND "userId" = $2
               AND "customNotificationChannelId" = $3 AND "ruleType" = $4
               AND ($5::uuid IS NULL OR "incidentSeverityId" = $5)
               AND ($6::uuid IS NULL OR "alertSeverityId" = $6)
               AND "deletedAt" IS NULL
           )"#,
    )
    .bind(project_id)
    .bind(user_id)
    .bind(channel_id)
    .bind(rule_type)
    .bind(incident_severity)
    .bind(alert_severity)
    .fetch_one(pool)
    .await?;
    if kept {
        return Ok(false);
    }
    sqlx::query(
        r#"INSERT INTO "UserNotificationRule"
           (_id, version, "projectId", "userId", "ruleType", "customNotificationChannelId",
            "incidentSeverityId", "alertSeverityId", "notifyAfterMinutes",
            "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, 0, $8, now(), now())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user_id)
    .bind(rule_type)
    .bind(channel_id)
    .bind(incident_severity)
    .bind(alert_severity)
    .bind(SYSTEM_ACTOR)
    .execute(pool)
    .await?;
    Ok(true)
}
