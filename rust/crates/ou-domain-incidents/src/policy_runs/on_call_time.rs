//! How long people are on call (`OnCallDutyPolicyTimeLog`), which the report of on-call time adds
//! up: one time for each rule that pages somebody, by name, through a team, or for as long as they
//! are on call in a schedule. It is open until the rule no longer does. Nobody is on call for an
//! archived policy, which pages nobody.

use chrono::{DateTime, Utc};
use ou_db_pg::{announce_insert, announce_update};
use sqlx::PgPool;
use uuid::Uuid;

const TIMES: &str = "OnCallDutyPolicyTimeLog";

/// Keeps the time of `schedule_id`, in which `on_call` is on call at `now`: everybody else's ends,
/// and each rule that pages whoever is on call has one open for them. What is right stays as it is,
/// so it also puts right what an earlier hand-off could not write.
pub(super) async fn keep_time_of_schedule(
    pool: &PgPool,
    schedule_id: Uuid,
    on_call: Option<Uuid>,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let ended: Vec<Uuid> = sqlx::query_scalar(
        r#"UPDATE "OnCallDutyPolicyTimeLog" log
           SET "endsAt" = $3, "updatedAt" = NOW(), "version" = log."version" + 1
           WHERE log."onCallDutyPolicyScheduleId" = $1 AND log."teamId" IS NULL
             AND log."endsAt" IS NULL AND log."deletedAt" IS NULL
             AND (log."userId" IS DISTINCT FROM $2
                  OR EXISTS (SELECT 1 FROM "OnCallDutyPolicy" policy
                             WHERE policy."_id" = log."onCallDutyPolicyId" AND policy."isArchived"))
           RETURNING log."_id""#,
    )
    .bind(schedule_id)
    .bind(on_call)
    .bind(now)
    .fetch_all(pool)
    .await?;
    announce_update(TIMES, &ended, &["endsAt"]).await;
    let Some(on_call) = on_call else {
        return Ok(());
    };
    let started: Vec<Uuid> = sqlx::query_scalar(
        r#"INSERT INTO "OnCallDutyPolicyTimeLog"
               ("_id", "version", "projectId", "onCallDutyPolicyId",
                "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyScheduleId", "userId",
                "startsAt", "createdByActorType", "createdAt", "updatedAt")
           SELECT gen_random_uuid(), 1, policy."projectId", policy."_id", rule."_id", $1, $2, $3,
                  'System', NOW(), NOW()
           FROM "OnCallDutyPolicyEscalationRule" rule
           JOIN "OnCallDutyPolicy" policy
             ON policy."_id" = rule."onCallDutyPolicyId" AND policy."deletedAt" IS NULL
            AND NOT policy."isArchived"
           WHERE rule."deletedAt" IS NULL
             AND EXISTS (SELECT 1 FROM "OnCallDutyPolicyEscalationRuleSchedule" paged
                         WHERE paged."onCallDutyPolicyEscalationRuleId" = rule."_id"
                           AND paged."onCallDutyPolicyScheduleId" = $1
                           AND NOT COALESCE(paged."pageNextInRotation", FALSE)
                           AND paged."deletedAt" IS NULL)
             AND EXISTS (SELECT 1 FROM "TeamMember" member
                         WHERE member."projectId" = policy."projectId" AND member."userId" = $2
                           AND member."hasAcceptedInvitation" = TRUE
                           AND member."deletedAt" IS NULL)
             AND NOT EXISTS (SELECT 1 FROM "OnCallDutyPolicyTimeLog" log
                             WHERE log."onCallDutyPolicyEscalationRuleId" = rule."_id"
                               AND log."onCallDutyPolicyScheduleId" = $1 AND log."userId" = $2
                               AND log."teamId" IS NULL AND log."endsAt" IS NULL
                               AND log."deletedAt" IS NULL)
           RETURNING "_id""#,
    )
    .bind(schedule_id)
    .bind(on_call)
    .bind(now)
    .fetch_all(pool)
    .await?;
    announce_insert(TIMES, &started).await;
    Ok(())
}

/// Ends everybody's time on `policies`, which page nobody from now on.
pub(crate) async fn end_time_on(pool: &PgPool, policies: &[Uuid]) -> Result<(), sqlx::Error> {
    let ended: Vec<Uuid> = sqlx::query_scalar(
        r#"UPDATE "OnCallDutyPolicyTimeLog"
           SET "endsAt" = NOW(), "updatedAt" = NOW(), "version" = "version" + 1
           WHERE "onCallDutyPolicyId" = ANY($1) AND "endsAt" IS NULL AND "deletedAt" IS NULL
           RETURNING "_id""#,
    )
    .bind(policies)
    .fetch_all(pool)
    .await?;
    announce_update(TIMES, &ended, &["endsAt"]).await;
    Ok(())
}

/// Starts the time on `policies` of everybody they page from now on, where it is not open yet: whom
/// a rule names, the members of its teams, and whoever is on call in its schedules, as their hand-offs
/// keep it.
pub(crate) async fn start_time_on(pool: &PgPool, policies: &[Uuid]) -> Result<(), sqlx::Error> {
    let started: Vec<Uuid> = sqlx::query_scalar(
        r#"INSERT INTO "OnCallDutyPolicyTimeLog"
               ("_id", "version", "projectId", "onCallDutyPolicyId",
                "onCallDutyPolicyEscalationRuleId", "teamId", "onCallDutyPolicyScheduleId",
                "userId", "startsAt", "createdByActorType", "createdAt", "updatedAt")
           SELECT gen_random_uuid(), 1, policy."projectId", policy."_id", rule."_id",
                  path."teamId", path."scheduleId", path."userId", NOW(), 'System', NOW(), NOW()
           FROM (
               SELECT "onCallDutyPolicyEscalationRuleId" AS "ruleId", NULL::uuid AS "teamId",
                      NULL::uuid AS "scheduleId", "userId"
               FROM "OnCallDutyPolicyEscalationRuleUser"
               WHERE "onCallDutyPolicyId" = ANY($1) AND "deletedAt" IS NULL
               UNION
               SELECT paged."onCallDutyPolicyEscalationRuleId", paged."teamId", NULL::uuid,
                      member."userId"
               FROM "OnCallDutyPolicyEscalationRuleTeam" paged
               JOIN "TeamMember" member
                 ON member."teamId" = paged."teamId" AND member."hasAcceptedInvitation" = TRUE
                AND member."deletedAt" IS NULL
               WHERE paged."onCallDutyPolicyId" = ANY($1) AND paged."deletedAt" IS NULL
               UNION
               SELECT paged."onCallDutyPolicyEscalationRuleId", NULL::uuid, schedule."_id",
                      schedule."currentUserIdOnRoster"
               FROM "OnCallDutyPolicyEscalationRuleSchedule" paged
               JOIN "OnCallDutyPolicySchedule" schedule
                 ON schedule."_id" = paged."onCallDutyPolicyScheduleId"
                AND schedule."deletedAt" IS NULL
               WHERE paged."onCallDutyPolicyId" = ANY($1) AND paged."deletedAt" IS NULL
                 AND NOT COALESCE(paged."pageNextInRotation", FALSE)
           ) path
           JOIN "OnCallDutyPolicyEscalationRule" rule
             ON rule."_id" = path."ruleId" AND rule."deletedAt" IS NULL
           JOIN "OnCallDutyPolicy" policy
             ON policy."_id" = rule."onCallDutyPolicyId" AND policy."deletedAt" IS NULL
            AND NOT policy."isArchived"
           WHERE EXISTS (SELECT 1 FROM "TeamMember" member
                         WHERE member."projectId" = policy."projectId"
                           AND member."userId" = path."userId"
                           AND member."hasAcceptedInvitation" = TRUE
                           AND member."deletedAt" IS NULL)
             AND NOT EXISTS (SELECT 1 FROM "OnCallDutyPolicyTimeLog" log
                             WHERE log."onCallDutyPolicyEscalationRuleId" = rule."_id"
                               AND log."userId" = path."userId"
                               AND log."teamId" IS NOT DISTINCT FROM path."teamId"
                               AND log."onCallDutyPolicyScheduleId"
                                   IS NOT DISTINCT FROM path."scheduleId"
                               AND log."endsAt" IS NULL AND log."deletedAt" IS NULL)
           RETURNING "_id""#,
    )
    .bind(policies)
    .fetch_all(pool)
    .await?;
    announce_insert(TIMES, &started).await;
    Ok(())
}
