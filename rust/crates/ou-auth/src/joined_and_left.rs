//! Somebody who becomes a member of a project, or of another of its teams, is told which on-call
//! policies page them from now on; somebody who leaves a team, which no longer do. A job of the
//! on-call side's decides that and tells them ([`MEMBER_JOINED_JOB`], [`MEMBERS_LEFT_JOB`]). It is
//! queued here: for whoever joined, with the settings they are told through
//! ([`crate::member_set_up`]).

use ou_db_pg::job_with_record::JobWithRecord;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{PgConnection, PgPool, Row};
use std::time::Duration;
use uuid::Uuid;

/// The job that follows a [`MemberJoined`], which is its data.
pub const MEMBER_JOINED_JOB: &str = "OnCallDutyPolicy:TellWhoJoined";
/// The job that follows [`MembersLeft`], which are its data.
pub const MEMBERS_LEFT_JOB: &str = "OnCallDutyPolicy:TellWhoLeft";

/// How long somebody who joined waits for the job: whoever is invited to several teams accepts
/// them one after another, and is told of all of them at once.
const FOR_THEIR_OTHER_TEAMS: Duration = Duration::from_secs(5);

/// Somebody who joined a project, or another of its teams.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemberJoined {
    pub project_id: Uuid,
    pub user_id: Uuid,
    /// The membership that put them in a team without an invitation. None when they had none
    /// before in the project: they joined it.
    pub membership_id: Option<Uuid>,
    /// Whether they joined before, and hear of it only now that their address is verified. The
    /// policies were told as they joined.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_late: bool,
}

impl MemberJoined {
    /// `user_id` joined the project.
    pub(crate) const fn project(project_id: Uuid, user_id: Uuid) -> Self {
        Self {
            project_id,
            user_id,
            membership_id: None,
            is_late: false,
        }
    }

    /// `user_id` was put in a team with `membership_id`.
    pub(crate) const fn team(project_id: Uuid, user_id: Uuid, membership_id: Uuid) -> Self {
        Self {
            membership_id: Some(membership_id),
            ..Self::project(project_id, user_id)
        }
    }

    /// Queues the job in `conn`'s transaction.
    pub(crate) async fn queue_on(&self, conn: &mut PgConnection) -> Result<(), sqlx::Error> {
        let (project, user) = (self.project_id, self.user_id);
        let with = self
            .membership_id
            .map_or_else(|| "project".to_string(), |id| id.to_string());
        let job = JobWithRecord {
            queue: "Worker",
            idempotency_key: format!("{MEMBER_JOINED_JOB}:{project}:{user}:{with}"),
            payload: json!({ "jobName": MEMBER_JOINED_JOB, "data": self }),
            held_for: FOR_THEIR_OTHER_TEAMS,
        };
        job.queue_on(conn).await
    }
}

/// Whether `memberships` of `user`, which are accepted in `conn`'s transaction, are the first they
/// have in `project`: they join it with them.
pub(crate) async fn joins_with(
    conn: &mut PgConnection,
    project: Uuid,
    user: Uuid,
    memberships: &[Uuid],
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT NOT EXISTS (
               SELECT 1 FROM "TeamMember"
               WHERE "projectId" = $1 AND "userId" = $2 AND "hasAcceptedInvitation" = TRUE
                 AND "deletedAt" IS NULL AND NOT ("_id" = ANY($3::uuid[])))"#,
    )
    .bind(project)
    .bind(user)
    .bind(memberships)
    .fetch_one(conn)
    .await
}

/// People who left teams of a project, and the escalation rules that name those teams: read at
/// once, because a team that is deleted takes them along.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MembersLeft {
    pub project_id: Uuid,
    pub leavers: Vec<Leaver>,
    pub rules: Vec<RuleOfTeam>,
}

/// Somebody, and the teams they left.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Leaver {
    pub user_id: Uuid,
    pub team_ids: Vec<Uuid>,
}

/// An escalation rule of an on-call policy that names a team.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleOfTeam {
    pub team_id: Uuid,
    pub team_name: String,
    pub policy_id: Uuid,
    pub policy_name: String,
    pub rule_id: Uuid,
    pub rule_name: String,
    pub rule_order: Option<i32>,
}

/// Queues the job for `leavers` of teams of `project`, unless no escalation rule names one of the
/// teams, as for most. They have left already, so what fails is logged.
pub async fn tell_who_left(pool: &PgPool, project: Uuid, leavers: Vec<Leaver>) {
    let told = async {
        let mut teams: Vec<Uuid> = leavers
            .iter()
            .flat_map(|leaver| leaver.team_ids.iter().copied())
            .collect();
        teams.sort_unstable();
        teams.dedup();
        let rules = rules_of_teams(pool, project, &teams).await?;
        if rules.is_empty() {
            return Ok(());
        }
        let left = MembersLeft {
            project_id: project,
            leavers,
            rules,
        };
        let job = JobWithRecord {
            queue: "Worker",
            idempotency_key: format!("{MEMBERS_LEFT_JOB}:{}", Uuid::new_v4()),
            payload: json!({ "jobName": MEMBERS_LEFT_JOB, "data": left }),
            held_for: Duration::ZERO,
        };
        queue(pool, &job).await
    };
    if let Err(error) = told.await {
        tracing::error!(%project, %error, "Could not queue what those who left a team are told of the on-call policies it is on");
    }
}

/// The rules that page `teams`; an archived policy pages nobody.
async fn rules_of_teams(
    pool: &PgPool,
    project: Uuid,
    teams: &[Uuid],
) -> Result<Vec<RuleOfTeam>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT DISTINCT team."_id" AS "teamId", team."name" AS "teamName",
                  policy."_id" AS "policyId", policy."name" AS "policyName",
                  rule."_id" AS "ruleId", rule."name" AS "ruleName", rule."order" AS "ruleOrder"
           FROM "OnCallDutyPolicyEscalationRuleTeam" paged
           JOIN "Team" team ON team."_id" = paged."teamId"
           JOIN "OnCallDutyPolicyEscalationRule" rule
             ON rule."_id" = paged."onCallDutyPolicyEscalationRuleId" AND rule."deletedAt" IS NULL
           JOIN "OnCallDutyPolicy" policy
             ON policy."_id" = rule."onCallDutyPolicyId" AND policy."deletedAt" IS NULL
            AND NOT policy."isArchived"
           WHERE paged."projectId" = $1 AND paged."teamId" = ANY($2::uuid[])
             AND paged."deletedAt" IS NULL"#,
    )
    .bind(project)
    .bind(teams)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            let name = |column: &str| -> Result<String, sqlx::Error> {
                Ok(row
                    .try_get::<Option<String>, _>(column)?
                    .unwrap_or_default())
            };
            Ok(RuleOfTeam {
                team_id: row.try_get("teamId")?,
                team_name: name("teamName")?,
                policy_id: row.try_get("policyId")?,
                policy_name: name("policyName")?,
                rule_id: row.try_get("ruleId")?,
                rule_name: name("ruleName")?,
                rule_order: row.try_get("ruleOrder")?,
            })
        })
        .collect()
}

async fn queue(pool: &PgPool, job: &JobWithRecord) -> Result<(), sqlx::Error> {
    let mut connection = pool.acquire().await?;
    job.queue_on(&mut connection).await
}
