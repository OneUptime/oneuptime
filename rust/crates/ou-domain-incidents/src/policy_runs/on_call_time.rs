//! How long people are on call (`OnCallDutyPolicyTimeLog`), which the report of on-call time adds
//! up: one time for each rule that pages somebody, by name, through a team, or for as long as they
//! are on call in a schedule. It is open until the rule no longer does. Nobody is on call for an
//! archived policy, which pages nobody.

use chrono::{DateTime, Utc};
use ou_db_pg::{announce_insert, announce_update};
use ou_model_hooks::on_call_now::ON_CALL_FOR_RULES;
use sqlx::{AssertSqlSafe, PgPool};
use uuid::Uuid;

const TIMES: &str = "OnCallDutyPolicyTimeLog";

/// Keeps the time of `schedule_id`, through which `on_call` are on call at `now`, each for a policy
/// in service that pages them: everybody else's ends, and each rule of theirs that pages whoever is
/// on call has one open for them. What is right stays as it is, so it also puts right what an
/// earlier hand-off could not write.
pub(super) async fn keep_time_of_schedule(
    pool: &PgPool,
    schedule_id: Uuid,
    on_call: &[(Uuid, Uuid)],
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let (policies, people): (Vec<Uuid>, Vec<Uuid>) = on_call.iter().copied().unzip();
    let ended: Vec<Uuid> = sqlx::query_scalar(
        r#"UPDATE "OnCallDutyPolicyTimeLog" log
           SET "endsAt" = $4, "updatedAt" = NOW(), "version" = log."version" + 1
           WHERE log."onCallDutyPolicyScheduleId" = $1 AND log."teamId" IS NULL
             AND log."endsAt" IS NULL AND log."deletedAt" IS NULL
             AND NOT EXISTS (SELECT 1 FROM unnest($2::uuid[], $3::uuid[]) AS on_call(policy, person)
                             WHERE on_call.policy = log."onCallDutyPolicyId"
                               AND on_call.person = log."userId")
           RETURNING log."_id""#,
    )
    .bind(schedule_id)
    .bind(&policies)
    .bind(&people)
    .bind(now)
    .fetch_all(pool)
    .await?;
    announce_update(TIMES, &ended, &["endsAt"]).await;
    let candidates: Vec<(Uuid, Uuid, Uuid, Uuid)> = sqlx::query_as(
        r#"SELECT policy."projectId", policy."_id", rule."_id", on_call.person
           FROM unnest($2::uuid[], $3::uuid[]) AS on_call(policy, person)
           JOIN "OnCallDutyPolicy" policy
             ON policy."_id" = on_call.policy AND policy."deletedAt" IS NULL
            AND NOT policy."isArchived"
           JOIN "OnCallDutyPolicyEscalationRule" rule
             ON rule."onCallDutyPolicyId" = policy."_id" AND rule."deletedAt" IS NULL
           WHERE EXISTS (SELECT 1 FROM "OnCallDutyPolicyEscalationRuleSchedule" paged
                         WHERE paged."onCallDutyPolicyEscalationRuleId" = rule."_id"
                           AND paged."onCallDutyPolicyScheduleId" = $1
                           AND NOT COALESCE(paged."pageNextInRotation", FALSE)
                           AND paged."deletedAt" IS NULL)
             AND EXISTS (SELECT 1 FROM "TeamMember" member
                         WHERE member."projectId" = policy."projectId"
                           AND member."userId" = on_call.person
                           AND member."hasAcceptedInvitation" = TRUE
                           AND member."deletedAt" IS NULL)
             AND NOT EXISTS (SELECT 1 FROM "OnCallDutyPolicyTimeLog" log
                             WHERE log."projectId" = policy."projectId"
                               AND log."onCallDutyPolicyEscalationRuleId" = rule."_id"
                               AND log."onCallDutyPolicyScheduleId" = $1
                               AND log."userId" = on_call.person
                               AND log."teamId" IS NULL AND log."endsAt" IS NULL
                               AND log."deletedAt" IS NULL)"#,
    )
    .bind(schedule_id)
    .bind(&policies)
    .bind(&people)
    .fetch_all(pool)
    .await?;
    if candidates.is_empty() {
        return Ok(());
    }
    let mut ids = Vec::with_capacity(candidates.len());
    let mut project_ids = Vec::with_capacity(candidates.len());
    let mut policy_ids = Vec::with_capacity(candidates.len());
    let mut rule_ids = Vec::with_capacity(candidates.len());
    let mut user_ids = Vec::with_capacity(candidates.len());
    for (project_id, policy_id, rule_id, user_id) in candidates {
        ids.push(Uuid::now_v7());
        project_ids.push(project_id);
        policy_ids.push(policy_id);
        rule_ids.push(rule_id);
        user_ids.push(user_id);
    }
    let started: Vec<Uuid> = sqlx::query_scalar(
        r#"INSERT INTO "OnCallDutyPolicyTimeLog"
               ("_id", "version", "projectId", "onCallDutyPolicyId",
                "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyScheduleId", "userId",
                "startsAt", "createdByActorType", "createdAt", "updatedAt")
           SELECT row.id, 1, row.project_id, row.policy_id, row.rule_id, $1,
                  row.user_id, $2, 'System', NOW(), NOW()
           FROM unnest($3::uuid[], $4::uuid[], $5::uuid[], $6::uuid[], $7::uuid[])
             AS row(id, project_id, policy_id, rule_id, user_id)
           WHERE NOT EXISTS (SELECT 1 FROM "OnCallDutyPolicyTimeLog" log
                             WHERE log."projectId" = row.project_id
                               AND log."onCallDutyPolicyEscalationRuleId" = row.rule_id
                               AND log."onCallDutyPolicyScheduleId" = $1
                               AND log."userId" = row.user_id
                               AND log."teamId" IS NULL AND log."endsAt" IS NULL
                               AND log."deletedAt" IS NULL)
           RETURNING "_id""#,
    )
    .bind(schedule_id)
    .bind(now)
    .bind(&ids)
    .bind(&project_ids)
    .bind(&policy_ids)
    .bind(&rule_ids)
    .bind(&user_ids)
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
    type Candidate = (Uuid, Uuid, Uuid, Option<Uuid>, Option<Uuid>, Uuid);
    let candidates: Vec<Candidate> = sqlx::query_as(AssertSqlSafe(format!(
        r#"SELECT policy."projectId", policy."_id", rule."_id",
                  path."teamId", path."scheduleId", path."userId"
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
               SELECT on_call.rule_id, NULL::uuid, on_call.schedule_id, on_call.user_id
               FROM ({ON_CALL_FOR_RULES}) on_call
               WHERE on_call.policy_id = ANY($1)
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
                             WHERE log."projectId" = policy."projectId"
                               AND log."onCallDutyPolicyEscalationRuleId" = rule."_id"
                               AND log."userId" = path."userId"
                               AND log."teamId" IS NOT DISTINCT FROM path."teamId"
                               AND log."onCallDutyPolicyScheduleId"
                                   IS NOT DISTINCT FROM path."scheduleId"
                               AND log."endsAt" IS NULL AND log."deletedAt" IS NULL)"#
    )))
    .bind(policies)
    .fetch_all(pool)
    .await?;
    if candidates.is_empty() {
        return Ok(());
    }
    let mut ids = Vec::with_capacity(candidates.len());
    let mut project_ids = Vec::with_capacity(candidates.len());
    let mut policy_ids = Vec::with_capacity(candidates.len());
    let mut rule_ids = Vec::with_capacity(candidates.len());
    let mut team_ids = Vec::with_capacity(candidates.len());
    let mut schedule_ids = Vec::with_capacity(candidates.len());
    let mut user_ids = Vec::with_capacity(candidates.len());
    for (project_id, policy_id, rule_id, team_id, schedule_id, user_id) in candidates {
        ids.push(Uuid::now_v7());
        project_ids.push(project_id);
        policy_ids.push(policy_id);
        rule_ids.push(rule_id);
        team_ids.push(team_id);
        schedule_ids.push(schedule_id);
        user_ids.push(user_id);
    }
    let started: Vec<Uuid> = sqlx::query_scalar(
        r#"INSERT INTO "OnCallDutyPolicyTimeLog"
               ("_id", "version", "projectId", "onCallDutyPolicyId",
                "onCallDutyPolicyEscalationRuleId", "teamId", "onCallDutyPolicyScheduleId",
                "userId", "startsAt", "createdByActorType", "createdAt", "updatedAt")
           SELECT row.id, 1, row.project_id, row.policy_id, row.rule_id,
                  row.team_id, row.schedule_id, row.user_id, NOW(), 'System', NOW(), NOW()
           FROM unnest($1::uuid[], $2::uuid[], $3::uuid[], $4::uuid[], $5::uuid[], $6::uuid[], $7::uuid[])
             AS row(id, project_id, policy_id, rule_id, team_id, schedule_id, user_id)
           WHERE NOT EXISTS (SELECT 1 FROM "OnCallDutyPolicyTimeLog" log
                             WHERE log."projectId" = row.project_id
                               AND log."onCallDutyPolicyEscalationRuleId" = row.rule_id
                               AND log."userId" = row.user_id
                               AND log."teamId" IS NOT DISTINCT FROM row.team_id
                               AND log."onCallDutyPolicyScheduleId"
                                   IS NOT DISTINCT FROM row.schedule_id
                               AND log."endsAt" IS NULL AND log."deletedAt" IS NULL)
           RETURNING "_id""#,
    )
    .bind(&ids)
    .bind(&project_ids)
    .bind(&policy_ids)
    .bind(&rule_ids)
    .bind(&team_ids)
    .bind(&schedule_ids)
    .bind(&user_ids)
    .fetch_all(pool)
    .await?;
    announce_insert(TIMES, &started).await;
    Ok(())
}
