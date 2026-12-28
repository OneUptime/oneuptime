//! Whom a rule's channel invites, and who they are in its workspace.
//!
//! - The people and teams the rule names, and whoever is on call in the schedules it names.
//! - The people the record has already, by the kinds the rule adds: its owners, the people given an
//!   incident role, the people an on-call policy has paged.
//!
//! Each is found in the workspace by the account they connected, or else, in Slack and Mattermost,
//! by their email address: nobody has to connect an account before a channel can have them. Only
//! members of the project are invited.
//!
//! Node: `getUsersIdsToInviteToChannel`, `findWorkspaceUserIdsToInvite`, `WorkspaceRecordPeople`
//! and `WorkspaceScheduleOnCall`.

use std::collections::HashMap;

use ou_db_pg::workspace_messaging::{
    WorkspaceEventType, WorkspaceInviteReason, WorkspaceRecord, WorkspaceType,
};
use ou_runtime::again::until_it_works;
use sqlx::{AssertSqlSafe, PgPool};
use uuid::Uuid;

use super::record::owner_tables;
use super::rule::ChannelRule;

/// The ids that read as one, each once, in order.
pub(crate) fn unique(ids: impl IntoIterator<Item = Uuid>) -> Vec<Uuid> {
    let mut unique: Vec<Uuid> = Vec::new();
    for id in ids {
        if !unique.contains(&id) {
            unique.push(id);
        }
    }
    unique
}

/// The people of `user_ids` who are members of the project, in order
/// (`ProjectMembership.getMemberUserIds`): a channel of the project is joined by nobody else.
pub(crate) async fn members_among(
    pool: &PgPool,
    project_id: Uuid,
    user_ids: &[Uuid],
) -> Result<Vec<Uuid>, sqlx::Error> {
    if user_ids.is_empty() {
        return Ok(Vec::new());
    }
    let members: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT DISTINCT "userId" FROM "TeamMember"
           WHERE "projectId" = $1 AND "userId" = ANY($2) AND "hasAcceptedInvitation" = TRUE
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(user_ids)
    .fetch_all(pool)
    .await?;
    Ok(user_ids
        .iter()
        .filter(|id| members.contains(id))
        .copied()
        .collect())
}

/// The members of teams.
pub(crate) async fn users_in_teams(
    pool: &PgPool,
    team_ids: &[Uuid],
) -> Result<Vec<Uuid>, sqlx::Error> {
    if team_ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_scalar(
        r#"SELECT "userId" FROM "TeamMember"
           WHERE "teamId" = ANY($1) AND "deletedAt" IS NULL
           GROUP BY "userId" ORDER BY MIN("createdAt")"#,
    )
    .bind(team_ids)
    .fetch_all(pool)
    .await
}

/// The people a record has now, of a kind a rule can add to its channel
/// (`WorkspaceRecordPeople.getUserIds`).
async fn people_of_record(
    pool: &PgPool,
    record: &WorkspaceRecord,
    reason: WorkspaceInviteReason,
) -> Result<Vec<Uuid>, sqlx::Error> {
    let Ok(id) = Uuid::try_parse(&record.id) else {
        return Ok(Vec::new());
    };
    match reason {
        WorkspaceInviteReason::Owners => {
            let Some((users, teams, column)) = owner_tables(record.event_type) else {
                return Ok(Vec::new());
            };
            let mut owners: Vec<Uuid> = sqlx::query_scalar(AssertSqlSafe(format!(
                r#"SELECT "userId" FROM "{users}"
                   WHERE "{column}" = $1 AND "deletedAt" IS NULL ORDER BY "createdAt""#
            )))
            .bind(id)
            .fetch_all(pool)
            .await?;
            let team_ids: Vec<Uuid> = sqlx::query_scalar(AssertSqlSafe(format!(
                r#"SELECT "teamId" FROM "{teams}"
                   WHERE "{column}" = $1 AND "deletedAt" IS NULL ORDER BY "createdAt""#
            )))
            .bind(id)
            .fetch_all(pool)
            .await?;
            owners.extend(users_in_teams(pool, &team_ids).await?);
            Ok(unique(owners))
        }
        WorkspaceInviteReason::Roles => {
            let sql = match record.event_type {
                WorkspaceEventType::Incident => {
                    r#"SELECT "userId" FROM "IncidentMember"
                       WHERE "incidentId" = $1 AND "deletedAt" IS NULL ORDER BY "createdAt""#
                }
                WorkspaceEventType::IncidentEpisode => {
                    r#"SELECT "userId" FROM "IncidentEpisodeRoleMember"
                       WHERE "incidentEpisodeId" = $1 AND "deletedAt" IS NULL ORDER BY "createdAt""#
                }
                _ => return Ok(Vec::new()),
            };
            let people: Vec<Uuid> = sqlx::query_scalar(sql).bind(id).fetch_all(pool).await?;
            Ok(unique(people))
        }
        // Not those paged only to be kept informed: they are not pulled into the response.
        WorkspaceInviteReason::OnCall => {
            let column = match record.event_type {
                WorkspaceEventType::Incident => "triggeredByIncidentId",
                WorkspaceEventType::Alert => "triggeredByAlertId",
                WorkspaceEventType::IncidentEpisode => "triggeredByIncidentEpisodeId",
                WorkspaceEventType::AlertEpisode => "triggeredByAlertEpisodeId",
                _ => return Ok(Vec::new()),
            };
            let people: Vec<Uuid> = sqlx::query_scalar(AssertSqlSafe(format!(
                r#"SELECT l."userId" FROM "UserOnCallLog" l
                   LEFT JOIN "OnCallDutyPolicyExecutionLog" e
                     ON e."_id" = l."onCallDutyPolicyExecutionLogId"
                   WHERE l."{column}" = $1 AND l."deletedAt" IS NULL
                     AND COALESCE(e."isObserverPage", FALSE) = FALSE
                   ORDER BY l."createdAt""#
            )))
            .bind(id)
            .fetch_all(pool)
            .await?;
            Ok(unique(people))
        }
    }
}

/// Whoever is on call now in schedules of the project, in the order of the schedules, each with the
/// names of the ones they are on call in (`WorkspaceScheduleOnCall.getPeopleOnCall`).
pub(crate) async fn on_call_in(
    pool: &PgPool,
    project_id: Uuid,
    schedule_ids: &[Uuid],
) -> Result<Vec<(Uuid, Vec<String>)>, sqlx::Error> {
    if schedule_ids.is_empty() {
        return Ok(Vec::new());
    }
    let schedules: Vec<(Uuid, Option<String>, Option<Uuid>)> = sqlx::query_as(
        r#"SELECT "_id", "name", "currentUserIdOnRoster" FROM "OnCallDutyPolicySchedule"
           WHERE "_id" = ANY($1) AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(schedule_ids)
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    let mut people: Vec<(Uuid, Vec<String>)> = Vec::new();
    for schedule_id in schedule_ids {
        let Some((_, name, Some(person))) = schedules.iter().find(|(id, ..)| id == schedule_id)
        else {
            continue;
        };
        add_on_call(&mut people, *person, name.iter().cloned());
    }
    Ok(people)
}

/// Adds somebody on call in `schedules` to `people`, or the schedules they were not yet known by.
pub(crate) fn add_on_call(
    people: &mut Vec<(Uuid, Vec<String>)>,
    person: Uuid,
    schedules: impl IntoIterator<Item = String>,
) {
    let at = match people.iter().position(|(known, _)| *known == person) {
        Some(at) => at,
        None => {
            people.push((person, Vec::new()));
            people.len() - 1
        }
    };
    if let Some((_, known)) = people.get_mut(at) {
        for schedule in schedules {
            if !schedule.trim().is_empty() && !known.contains(&schedule) {
                known.push(schedule);
            }
        }
    }
}

/// Who a rule adds to the channel it just opened for `record`. A kind of person that cannot be
/// read is left out, and the rest are still invited.
pub(crate) async fn invited_by(
    pool: &PgPool,
    record: &WorkspaceRecord,
    rule: &ChannelRule,
) -> Vec<Uuid> {
    let Ok(project_id) = Uuid::try_parse(&record.project_id) else {
        return Vec::new();
    };
    let ids = |ids: Vec<String>| -> Vec<Uuid> {
        ids.iter()
            .filter_map(|id| Uuid::try_parse(id).ok())
            .collect()
    };
    let or_none = |what: &str, read: Result<Vec<Uuid>, sqlx::Error>| {
        read.unwrap_or_else(|error| {
            tracing::error!(
                record_id = %record.id,
                rule_id = %rule.id,
                error = %error,
                "the {what} a rule adds to a record's new channel could not be read; the others are invited"
            );
            Vec::new()
        })
    };
    // The channel is open already: these are not asked for again.
    let again = "reading whom a rule adds to a record's new channel";
    let mut invited = ids(rule.invited_users());
    let teams = ids(rule.invited_teams());
    let in_teams = until_it_works(again, || users_in_teams(pool, &teams)).await;
    invited.extend(or_none("teams", in_teams));
    // Microsoft Teams adds nobody to a channel: whoever is on call is mentioned there instead.
    if rule.workspace_type != WorkspaceType::MicrosoftTeams {
        let schedules = rule.invited_schedules();
        let on_call = until_it_works(again, || on_call_in(pool, project_id, &schedules)).await;
        invited.extend(or_none(
            "people on call",
            on_call.map(|people| people.into_iter().map(|(person, _)| person).collect()),
        ));
    }
    for (reason, what) in [
        (WorkspaceInviteReason::OnCall, "people paged"),
        (WorkspaceInviteReason::Roles, "people given a role"),
        (WorkspaceInviteReason::Owners, "owners"),
    ] {
        if rule.invites(reason) {
            let people = until_it_works(again, || people_of_record(pool, record, reason)).await;
            invited.extend(or_none(what, people));
        }
    }
    let invited = unique(invited);
    let members = until_it_works(again, || members_among(pool, project_id, &invited)).await;
    or_none("members", members)
}

/// Whom a channel invites, as the workspace knows them.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Invitees {
    /// Each person found, with their account.
    pub(crate) found: Vec<(Uuid, String)>,
    /// Who was not.
    pub(crate) not_found: Vec<Uuid>,
}

/// The accounts people connected in a workspace.
pub(crate) async fn connected_accounts(
    pool: &PgPool,
    project_id: Uuid,
    workspace: WorkspaceType,
    user_ids: &[Uuid],
) -> Result<HashMap<Uuid, String>, sqlx::Error> {
    let accounts: Vec<(Uuid, String)> = sqlx::query_as(
        r#"SELECT DISTINCT ON ("userId") "userId", "workspaceUserId"
           FROM "WorkspaceUserAuthToken"
           WHERE "projectId" = $1 AND "workspaceType" = $2 AND "userId" = ANY($3)
             AND "createdByUserId" IS NULL AND "deletedAt" IS NULL AND "workspaceUserId" <> ''
           ORDER BY "userId", "createdAt" DESC"#,
    )
    .bind(project_id)
    .bind(workspace.as_str())
    .bind(user_ids)
    .fetch_all(pool)
    .await?;
    Ok(accounts.into_iter().collect())
}

/// People's email addresses.
pub(crate) async fn emails(
    pool: &PgPool,
    user_ids: &[Uuid],
) -> Result<HashMap<Uuid, String>, sqlx::Error> {
    let emails: Vec<(Uuid, String)> = sqlx::query_as(
        r#"SELECT "_id", "email"::text FROM "User"
           WHERE "_id" = ANY($1) AND "email" IS NOT NULL AND "deletedAt" IS NULL"#,
    )
    .bind(user_ids)
    .fetch_all(pool)
    .await?;
    Ok(emails.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn connected_accounts_ignores_links_with_a_creator(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project = Uuid::new_v4();
        let typed_user = Uuid::new_v4();
        let signed_user = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'Record People', $2, NOW(), NOW(), 1)"#,
        )
        .bind(project)
        .bind(format!("rp-{}", project.simple()))
        .execute(&pool)
        .await?;
        for (uid, tag) in [(typed_user, "typed"), (signed_user, "signed")] {
            sqlx::query(
                r#"INSERT INTO "User" ("_id", "email", "name", "slug", "createdAt", "updatedAt", "version")
                   VALUES ($1, $2, $3, $4, NOW(), NOW(), 1)"#,
            )
            .bind(uid)
            .bind(format!("{tag}@example.com"))
            .bind(tag)
            .bind(format!("{tag}-{}", uid.simple()))
            .execute(&pool)
            .await?;
        }
        sqlx::query(
            r#"INSERT INTO "WorkspaceUserAuthToken" (
                   "_id", "projectId", "userId", "workspaceType", "workspaceUserId", "authToken",
                   "miscData", "createdByUserId", "createdAt", "updatedAt", "version"
               ) VALUES
                   ($1, $2, $3, 'Slack', 'U_TYPED', '', '{}'::jsonb, $3, NOW(), NOW(), 1),
                   ($4, $2, $5, 'Slack', 'U_SIGNED', '', '{}'::jsonb, NULL, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(typed_user)
        .bind(Uuid::new_v4())
        .bind(signed_user)
        .execute(&pool)
        .await?;

        let found = connected_accounts(
            &pool,
            project,
            WorkspaceType::Slack,
            &[typed_user, signed_user],
        )
        .await?;
        assert!(!found.contains_key(&typed_user));
        assert_eq!(
            found.get(&signed_user).map(String::as_str),
            Some("U_SIGNED")
        );
        Ok(())
    }
}
