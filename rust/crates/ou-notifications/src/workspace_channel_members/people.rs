//! Who the people of a record's channels are in OneUptime: the accounts they connected, their names
//! and pictures, the project's members among them, and the people of the project's teams.

use std::collections::HashMap;

use ou_db_pg::workspace_messaging::WorkspaceType;
use sqlx::PgPool;
use uuid::Uuid;

use crate::record_channels::people::members_among;

/// A person as OneUptime knows them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Person {
    pub(super) name: String,
    pub(super) email: String,
    pub(super) has_profile_picture: bool,
}

/// What a project calls someone only invited to it: the name typed with their invitation, else the
/// address they were invited at (`WithheldProfile`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Withheld {
    pub(super) invitee_name: Option<String>,
    pub(super) invitee_email: Option<String>,
}

/// A person's row: their id, name, address and picture.
type UserRow = (Uuid, Option<String>, Option<String>, Option<Uuid>);

/// A text column, trimmed; none for nothing or only blanks.
fn trimmed(value: Option<String>) -> Option<String> {
    value
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
}

/// People by id (`getUsers`): their names, addresses and whether they have a picture.
pub(super) async fn people(
    pool: &PgPool,
    user_ids: &[Uuid],
) -> Result<HashMap<Uuid, Person>, sqlx::Error> {
    if user_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<UserRow> = sqlx::query_as(
        r#"SELECT "_id", "name"::text, "email"::text, "profilePictureId" FROM "User"
           WHERE "_id" = ANY($1) AND "deletedAt" IS NULL"#,
    )
    .bind(user_ids)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, name, email, picture)| {
            (
                id,
                Person {
                    name: name.unwrap_or_default(),
                    email: email.unwrap_or_default(),
                    has_profile_picture: picture.is_some(),
                },
            )
        })
        .collect())
}

/// The account `user_id` connected in a workspace, in the project
/// (`getWorkspaceUserIdFromOneUptimeUserId`): their newest.
pub(super) async fn connected_account(
    pool: &PgPool,
    project_id: Uuid,
    workspace: WorkspaceType,
    user_id: Uuid,
) -> Result<Option<String>, sqlx::Error> {
    let account: Option<Option<String>> = sqlx::query_scalar(
        r#"SELECT "workspaceUserId" FROM "WorkspaceUserAuthToken"
           WHERE "projectId" = $1 AND "workspaceType" = $2 AND "userId" = $3
             AND "createdByUserId" IS NULL AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(workspace.as_str())
    .bind(user_id)
    .fetch_optional(pool)
    .await?;
    Ok(trimmed(account.flatten()))
}

/// Who connected each of `accounts` in a workspace, in the project: their OneUptime account by the
/// workspace's. Where two people connected one account, the first who did is it, as Node's list,
/// newest first, leaves it.
pub(super) async fn owners_of_accounts(
    pool: &PgPool,
    project_id: Uuid,
    workspace: WorkspaceType,
    accounts: &[String],
) -> Result<HashMap<String, Uuid>, sqlx::Error> {
    if accounts.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<(Option<String>, Option<Uuid>)> = sqlx::query_as(
        r#"SELECT "workspaceUserId", "userId" FROM "WorkspaceUserAuthToken"
           WHERE "projectId" = $1 AND "workspaceType" = $2 AND "workspaceUserId" = ANY($3)
             AND "createdByUserId" IS NULL AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC"#,
    )
    .bind(project_id)
    .bind(workspace.as_str())
    .bind(accounts)
    .fetch_all(pool)
    .await?;
    let mut owners = HashMap::new();
    for (account, user) in rows {
        if let (Some(account), Some(user)) = (account.filter(|id| !id.is_empty()), user) {
            owners.insert(account, user);
        }
    }
    Ok(owners)
}

/// The project's members with these email addresses (`getProjectMembersByEmail`), by address in
/// lower case.
pub(super) async fn members_by_email(
    pool: &PgPool,
    project_id: Uuid,
    emails: &[String],
) -> Result<HashMap<String, Uuid>, sqlx::Error> {
    if emails.is_empty() {
        return Ok(HashMap::new());
    }
    let users: Vec<(Uuid, String)> = sqlx::query_as(
        r#"SELECT "_id", lower(btrim("email"::text)) FROM "User"
           WHERE lower(btrim("email"::text)) = ANY($1) AND "deletedAt" IS NULL"#,
    )
    .bind(emails)
    .fetch_all(pool)
    .await?;
    let ids: Vec<Uuid> = users.iter().map(|(id, _)| *id).collect();
    let members = members_among(pool, project_id, &ids).await?;
    Ok(users
        .into_iter()
        .filter(|(id, email)| members.contains(id) && !email.is_empty())
        .map(|(id, email)| (email, id))
        .collect())
}

/// Everybody in the project's teams among `team_ids` who accepted, each once, newest first as
/// Node lists them (`TeamMemberService.getUsersInTeams`, accepted only): another project's team
/// adds nobody.
pub(super) async fn people_of_teams(
    pool: &PgPool,
    project_id: Uuid,
    team_ids: &[Uuid],
) -> Result<Vec<Uuid>, sqlx::Error> {
    if team_ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT m."userId" FROM "TeamMember" m
           JOIN "Team" t ON t."_id" = m."teamId"
           JOIN "User" u ON u."_id" = m."userId"
           WHERE t."_id" = ANY($1) AND t."projectId" = $2 AND t."deletedAt" IS NULL
             AND m."hasAcceptedInvitation" = TRUE AND m."deletedAt" IS NULL
             AND u."deletedAt" IS NULL
           ORDER BY m."createdAt" DESC"#,
    )
    .bind(team_ids)
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    let mut people: Vec<Uuid> = Vec::new();
    for person in rows {
        if !people.contains(&person) {
            people.push(person);
        }
    }
    Ok(people)
}

/// The project's members among `user_ids`, as a set of ids (`ProjectMembership.getMemberUserIds`).
pub(super) async fn members(
    pool: &PgPool,
    project_id: Uuid,
    user_ids: &[Uuid],
) -> Result<Vec<Uuid>, sqlx::Error> {
    members_among(pool, project_id, user_ids).await
}

/// The people among `user_ids` only invited to the project - none of their memberships of it is
/// accepted - and what it calls each (`readWithheldProfilesInProject`): the name typed with their
/// newest invitation that has one, and the address of their newest that kept one.
pub(super) async fn withheld(
    pool: &PgPool,
    project_id: Uuid,
    user_ids: &[Uuid],
) -> Result<HashMap<Uuid, Withheld>, sqlx::Error> {
    if user_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<(Uuid, Option<String>, Option<String>)> = sqlx::query_as(
        r#"SELECT m."userId", m."inviteeName"::text, m."inviteeEmail"::text FROM "TeamMember" m
           WHERE m."projectId" = $1 AND m."userId" = ANY($2)
             AND m."hasAcceptedInvitation" = FALSE AND m."deletedAt" IS NULL
             AND NOT EXISTS (
                 SELECT 1 FROM "TeamMember" a
                 WHERE a."projectId" = $1 AND a."userId" = m."userId"
                   AND a."hasAcceptedInvitation" = TRUE AND a."deletedAt" IS NULL)
           ORDER BY m."createdAt" DESC"#,
    )
    .bind(project_id)
    .bind(user_ids)
    .fetch_all(pool)
    .await?;
    let mut withheld: HashMap<Uuid, Withheld> = HashMap::new();
    for (user, name, email) in rows {
        let entry = withheld.entry(user).or_default();
        if entry.invitee_name.is_none() {
            entry.invitee_name = trimmed(name);
        }
        if entry.invitee_email.is_none() {
            entry.invitee_email = trimmed(email);
        }
    }
    Ok(withheld)
}

/// What the project calls somebody OneUptime read for it (`getNameInProject`): someone only invited
/// by the name typed for them, else the address they were invited at, else their account's; anyone
/// else by their name, else their address. Empty when there is neither.
pub(super) fn name_in_project(person: Option<&Person>, withheld: Option<&Withheld>) -> String {
    let email = person.map_or("", |person| person.email.trim());
    if let Some(withheld) = withheld {
        return withheld
            .invitee_name
            .as_deref()
            .or(withheld.invitee_email.as_deref())
            .unwrap_or(email)
            .to_string();
    }
    match person.map_or("", |person| person.name.trim()) {
        "" => email.to_string(),
        name => name.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn someone_only_invited_is_named_as_the_project_named_them() {
        let person = Person {
            name: "Ada Lovelace".to_string(),
            email: " ada@example.com ".to_string(),
            has_profile_picture: true,
        };
        assert_eq!(name_in_project(Some(&person), None), "Ada Lovelace");
        let typed = Withheld {
            invitee_name: Some("Ada from Ops".to_string()),
            invitee_email: Some("ada@ops.example.com".to_string()),
        };
        assert_eq!(name_in_project(Some(&person), Some(&typed)), "Ada from Ops");
        let addressed = Withheld {
            invitee_name: None,
            invitee_email: Some("ada@ops.example.com".to_string()),
        };
        assert_eq!(
            name_in_project(Some(&person), Some(&addressed)),
            "ada@ops.example.com"
        );
        assert_eq!(
            name_in_project(Some(&person), Some(&Withheld::default())),
            "ada@example.com"
        );
        let unnamed = Person {
            name: " ".to_string(),
            ..person
        };
        assert_eq!(name_in_project(Some(&unnamed), None), "ada@example.com");
        assert_eq!(name_in_project(None, None), "");
    }

    #[tokio::test]
    async fn connected_account_and_owners_ignore_links_with_a_creator(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project = Uuid::new_v4();
        let typed_user = Uuid::new_v4();
        let signed_user = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'Chan Members', $2, NOW(), NOW(), 1)"#,
        )
        .bind(project)
        .bind(format!("chm-{}", project.simple()))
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

        assert_eq!(
            connected_account(&pool, project, WorkspaceType::Slack, typed_user).await?,
            None
        );
        assert_eq!(
            connected_account(&pool, project, WorkspaceType::Slack, signed_user).await?,
            Some("U_SIGNED".to_owned())
        );

        let owners = owners_of_accounts(
            &pool,
            project,
            WorkspaceType::Slack,
            &["U_TYPED".to_owned(), "U_SIGNED".to_owned()],
        )
        .await?;
        assert!(!owners.contains_key("U_TYPED"));
        assert_eq!(owners.get("U_SIGNED"), Some(&signed_user));
        Ok(())
    }
}
