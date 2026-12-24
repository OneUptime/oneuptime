//! Which OneUptime project something in a chat is for. A Slack workspace or a Microsoft 365
//! organization can be connected to several, such as production and staging, and what it sends
//! names none of them (Node's `WorkspaceProjectResolution`).
//!
//! What was used tells it best: a form, a card or a Home is drawn for one project. Then the
//! channel: a record's own, or one that only one of the projects posts to. Then the person, who
//! may be a member of only one. What none of these tells is not guessed: they are asked
//! ([`crate::router::project_choice`]), or told where to ask for it again.
//!
//! A Home asks nobody. It shows the project they switched to last, or else the first of theirs
//! (`WorkspaceHomeProject`).

use std::collections::HashMap;

use chrono::Utc;
use ou_base_api::AuthResolver;
use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_markdown::{FeedMarkdown, MarkdownArg};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

use crate::chat_answers::ChatAnswer;
use crate::chat_members::{
    connected_projects, member_of_connected, memberships, unreadable, ChatMember, ChatRefusal,
    ChatWorkspace,
};
use crate::workspace_refusal::workspace_display_name;

/// The records that have channels of their own.
const RECORDS_WITH_CHANNELS: [&str; 7] = [
    "Alert",
    "AlertEpisode",
    "Incident",
    "IncidentEpisode",
    "Monitor",
    "OnCallDutyPolicy",
    "ScheduledMaintenance",
];

/// A project, as somebody chooses it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NamedProject {
    pub project_id: Uuid,
    pub name: String,
}

/// What a request tells of the project it is for.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ProjectClues<'a> {
    /// The project that the form, the card or the Home it came from was drawn for, or that they
    /// chose for it.
    pub(crate) drawn_for: Option<Uuid>,
    /// The channel it was made in. A direct message is in none: each project writes there.
    pub(crate) channel_id: Option<&'a str>,
}

/// Why there is nobody to do what was asked as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NoMember {
    /// They may not, in the project it is for, where that is known.
    Refused(ChatRefusal, Option<Uuid>),
    /// It could be for any project of the workspace, and their account is connected in none.
    ConnectedInNone,
    /// It could be for any of these, which they are a member of.
    InSeveral(Vec<NamedProject>),
}

impl From<ChatRefusal> for NoMember {
    fn from(refusal: ChatRefusal) -> Self {
        Self::Refused(refusal, None)
    }
}

impl NoMember {
    /// Whether they are to connect their account first.
    pub(crate) fn is_not_connected(&self) -> bool {
        matches!(
            self,
            Self::ConnectedInNone | Self::Refused(ChatRefusal::NotConnected, _)
        )
    }
}

/// The member `chat_user_id` acts as, in the project that what they asked for is for.
pub(crate) async fn member_of_request(
    pool: &PgPool,
    auth: Option<&dyn AuthResolver>,
    workspace: ChatWorkspace<'_>,
    chat_user_id: &str,
    clues: ProjectClues<'_>,
) -> Result<ChatMember, NoMember> {
    let projects = connected_projects(pool, workspace).await?;
    let told = match (projects.as_slice(), clues.drawn_for) {
        ([], _) => return Err(ChatRefusal::NotConnected.into()),
        (projects, Some(project_id)) if projects.contains(&project_id) => Some(project_id),
        // It was for that project, so it is done in no other.
        (_, Some(_)) => {
            let why = no_longer_connected(workspace.kind());
            return Err(ChatRefusal::Said(why).into());
        }
        ([only], None) => Some(*only),
        (projects, None) => match clues.channel_id {
            Some(channel_id) => project_of_channel(pool, workspace.kind(), projects, channel_id)
                .await
                .map_err(|error| unreadable(&error))?,
            None => None,
        },
    };
    if let Some(project_id) = told {
        let member = member_of_connected(pool, auth, workspace, project_id, chat_user_id).await;
        return member.map_err(|refusal| NoMember::Refused(refusal, Some(project_id)));
    }

    let found = memberships(pool, auth, workspace, &projects, chat_user_id).await?;
    // Whoever may be a member there too could mean that one.
    let unknown = found
        .refused
        .iter()
        .find(|(_, refusal)| matches!(refusal, ChatRefusal::Unavailable(_)));
    if let Some((project_id, refusal)) = unknown {
        return Err(NoMember::Refused(refusal.clone(), Some(*project_id)));
    }
    let ids: Vec<Uuid> = found.members.iter().map(|m| m.project_id).collect();
    if ids.len() > 1 {
        let projects = named_projects(pool, &ids).await;
        return Err(NoMember::InSeveral(
            projects.map_err(|error| unreadable(&error))?,
        ));
    }
    let refused = found.refused.into_iter().next();
    let refused = refused.map_or(NoMember::ConnectedInNone, |(project_id, refusal)| {
        NoMember::Refused(refusal, Some(project_id))
    });
    found.members.into_iter().next().ok_or(refused)
}

/// The one of `projects` that a channel tells: whose record it is the channel of, or else the
/// only one that posted there lately.
async fn project_of_channel(
    pool: &PgPool,
    workspace: WorkspaceType,
    projects: &[Uuid],
    channel_id: &str,
) -> Result<Option<Uuid>, sqlx::Error> {
    let of_records: Vec<String> = RECORDS_WITH_CHANNELS
        .iter()
        .map(|table| {
            format!(
                r#"SELECT "projectId" FROM "{table}"
                   WHERE "projectId" = ANY($1) AND "deletedAt" IS NULL
                     AND "postUpdatesToWorkspaceChannels" @> $2"#
            )
        })
        .collect();
    let mut found: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(of_records.join(" UNION ")))
        .bind(projects)
        .bind(json!([{ "id": channel_id }]))
        .fetch_all(pool)
        .await?;
    if found.is_empty() {
        found = sqlx::query_scalar(
            r#"SELECT "project"."id" FROM unnest($1::uuid[]) AS "project"("id")
               WHERE EXISTS (
                   SELECT 1 FROM "WorkspaceNotificationLog" l
                   WHERE l."projectId" = "project"."id" AND l."workspaceType" = $2
                     AND l."channelId" = $3 AND l."status" = 'Success'
                     AND l."deletedAt" IS NULL
                     AND l."createdAt" > NOW() - INTERVAL '90 days')"#,
        )
        .bind(projects)
        .bind(workspace.as_str())
        .bind(channel_id)
        .fetch_all(pool)
        .await?;
    }
    Ok(match found.as_slice() {
        [only] => Some(*only),
        _ => None,
    })
}

/// The projects of `ids` with their names, in the order of `ids`.
pub(crate) async fn named_projects(
    pool: &PgPool,
    ids: &[Uuid],
) -> Result<Vec<NamedProject>, sqlx::Error> {
    let names: Vec<(Uuid, Option<String>)> = sqlx::query_as(
        r#"SELECT "_id", "name" FROM "Project" WHERE "_id" = ANY($1) AND "deletedAt" IS NULL"#,
    )
    .bind(ids)
    .fetch_all(pool)
    .await?;
    let mut names: HashMap<Uuid, Option<String>> = names.into_iter().collect();
    Ok(ids
        .iter()
        .filter_map(|project_id| {
            let name = names.remove(project_id)?.unwrap_or_default();
            let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
            Some(NamedProject {
                project_id: *project_id,
                name: if name.is_empty() {
                    "Project".to_owned()
                } else {
                    name
                },
            })
        })
        .collect())
}

/// How a chat's own people call what is connected to OneUptime.
const fn workspace_noun(workspace: WorkspaceType) -> &'static str {
    match workspace {
        WorkspaceType::Slack => "Slack workspace",
        WorkspaceType::MicrosoftTeams => "Microsoft 365 organization",
        WorkspaceType::Mattermost => "Mattermost team",
        WorkspaceType::Matrix => "Matrix homeserver",
    }
}

fn no_longer_connected(workspace: WorkspaceType) -> String {
    format!(
        "This is for a project that is no longer connected to this {}, so nothing was done.",
        workspace_noun(workspace)
    )
}

/// What somebody is told who may not switch their Home to the project they picked, or no longer
/// may.
pub(crate) fn switch_refused(workspace: WorkspaceType) -> String {
    let chat = workspace_display_name(workspace);
    format!("⚠️ You can't switch to that project: you're no longer a member of it, or your {chat} account isn't connected there.")
}

/// "This Slack workspace is connected to more than one OneUptime project".
pub(crate) fn connected_to_several(workspace: WorkspaceType, product_name: &str) -> String {
    format!(
        "This {} is connected to more than one {product_name} project",
        workspace_noun(workspace)
    )
}

/// What somebody is told whose account is connected in none of several projects. A button to
/// connect it would have to pick one of them.
pub(crate) fn connect_in_one_first(workspace: WorkspaceType, product_name: &str) -> ChatAnswer {
    let lead = connected_to_several(workspace, product_name);
    let chat = workspace_display_name(workspace);
    ChatAnswer::of(FeedMarkdown::template(
        &[
            "",
            ", and your ",
            " account isn't connected in any of them yet. In ",
            ", open the project you use and connect your account under **User Settings → Workspace → ",
            "**, then try again.",
        ],
        &[lead.as_str(), chat, product_name, chat].map(MarkdownArg::Text),
    ))
}

/// What somebody in several projects is told who cannot be asked which one they mean.
pub(crate) fn ask_in_its_channel(workspace: WorkspaceType, product_name: &str) -> ChatAnswer {
    let lead = connected_to_several(workspace, product_name);
    ChatAnswer::plain(&format!(
        "{lead}, so {product_name} can't tell which one you mean here. Try again in a channel of the project you mean, such as one of its incident channels."
    ))
}

/// Whose Home somebody sees, and the projects they can switch it to.
#[derive(Debug, Clone)]
pub struct ResolvedHome {
    /// Who they are in the project it shows.
    pub member: ChatMember,
    pub is_in_several_projects: bool,
    /// All their projects, in the order these were connected; none for somebody in one.
    pub choices: Vec<NamedProject>,
}

/// The Home of `chat_user_id`: of `chosen_project_id` where they are a member of it, or else of
/// the project they switched to last, or else of the first of theirs that was connected.
pub async fn resolve_home_member(
    pool: &PgPool,
    auth: Option<&dyn AuthResolver>,
    workspace: ChatWorkspace<'_>,
    chat_user_id: &str,
    chosen_project_id: Option<Uuid>,
) -> Result<ResolvedHome, ChatRefusal> {
    let projects = connected_projects(pool, workspace).await?;
    let found = memberships(pool, auth, workspace, &projects, chat_user_id).await?;
    let ids: Vec<Uuid> = found.members.iter().map(|m| m.project_id).collect();
    let is_in_several_projects = ids.len() > 1;
    let shown = match chosen_project_id.filter(|chosen| ids.contains(chosen)) {
        Some(chosen) => Some(chosen),
        None if is_in_several_projects => {
            get_chosen_project(pool, workspace.workspace_type(), chat_user_id, &ids).await
        }
        None => None,
    };
    let shown = shown.or_else(|| ids.first().copied());
    let member = found
        .members
        .into_iter()
        .find(|member| Some(member.project_id) == shown);
    let Some(member) = member else {
        let refused = found.refused.into_iter().next();
        return Err(refused.map_or(ChatRefusal::NotConnected, |(_, refusal)| refusal));
    };
    let choices = if is_in_several_projects {
        named_projects(pool, &ids).await.unwrap_or_else(|error| {
            tracing::warn!(%error, "Could not read the projects somebody can switch their Home to.");
            Vec::new()
        })
    } else {
        Vec::new()
    };
    Ok(ResolvedHome {
        member,
        is_in_several_projects,
        choices,
    })
}

/// Keeps the project somebody switched their Home to (`WorkspaceHomeChoice`). It is switched
/// whether or not that can be kept.
pub async fn remember_chosen_project(
    pool: &PgPool,
    workspace_type: &str,
    workspace_user_id: &str,
    project_id: Uuid,
) {
    let user_id = workspace_user_id.trim();
    if user_id.is_empty() {
        return;
    }
    let kept = sqlx::query(
        r#"INSERT INTO "WorkspaceHomeChoice" (
               "_id", "projectId", "workspaceType", "workspaceUserId",
               "chosenAt", "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, $3, $4, $5, $5, $5, 1)
           ON CONFLICT ("projectId", "workspaceType", "workspaceUserId")
           DO UPDATE SET
               "chosenAt" = EXCLUDED."chosenAt",
               "updatedAt" = EXCLUDED."updatedAt",
               "deletedAt" = NULL,
               "version" = "WorkspaceHomeChoice"."version" + 1"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(workspace_type)
    .bind(user_id)
    .bind(Utc::now())
    .execute(pool)
    .await;
    if let Err(error) = kept {
        tracing::error!(%project_id, workspace_type, %error, "Could not keep the project a chat Home was switched to.");
    }
}

/// The one of `member_project_ids` that somebody switched their Home to last.
pub async fn get_chosen_project(
    pool: &PgPool,
    workspace_type: &str,
    workspace_user_id: &str,
    member_project_ids: &[Uuid],
) -> Option<Uuid> {
    let user_id = workspace_user_id.trim();
    if user_id.is_empty() || member_project_ids.is_empty() {
        return None;
    }
    sqlx::query_scalar(
        r#"SELECT "projectId" FROM "WorkspaceHomeChoice"
           WHERE "workspaceType" = $1 AND "workspaceUserId" = $2
             AND "projectId" = ANY($3) AND "deletedAt" IS NULL
           ORDER BY "chosenAt" DESC LIMIT 1"#,
    )
    .bind(workspace_type)
    .bind(user_id)
    .bind(member_project_ids)
    .fetch_optional(pool)
    .await
    .unwrap_or_else(|error| {
        tracing::warn!(%error, "Could not read the project a chat Home was switched to last.");
        None
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whoever_cannot_be_asked_is_told_what_to_do() {
        let in_slack = connect_in_one_first(WorkspaceType::Slack, "Acme Ops");
        assert_eq!(in_slack.markdown, "This Slack workspace is connected to more than one Acme Ops project, and your Slack account isn't connected in any of them yet. In Acme Ops, open the project you use and connect your account under **User Settings → Workspace → Slack**, then try again.");
        let in_teams = ask_in_its_channel(WorkspaceType::MicrosoftTeams, "Acme Ops");
        assert_eq!(in_teams.text, "This Microsoft 365 organization is connected to more than one Acme Ops project, so Acme Ops can't tell which one you mean here. Try again in a channel of the project you mean, such as one of its incident channels.");
    }

    #[tokio::test]
    async fn a_project_is_named_and_a_choice_of_nobody_is_not_kept(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let [first, second, blank] = [Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4()];
        for (project_id, name) in [
            (first, "Acme\n Production "),
            (second, "Staging"),
            (blank, " "),
        ] {
            sqlx::query(
                r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
                   VALUES ($1, $2, $3, NOW(), NOW(), 1)"#,
            )
            .bind(project_id)
            .bind(name)
            .bind(format!("p-{}", project_id.simple()))
            .execute(&pool)
            .await?;
        }
        let named = named_projects(&pool, &[second, Uuid::new_v4(), blank, first]).await?;
        let names: Vec<(Uuid, &str)> = named
            .iter()
            .map(|project| (project.project_id, project.name.as_str()))
            .collect();
        assert_eq!(
            names,
            [
                (second, "Staging"),
                (blank, "Project"),
                (first, "Acme Production")
            ]
        );

        remember_chosen_project(&pool, "Slack", "   ", first).await;
        let of_nobody = get_chosen_project(&pool, "Slack", "   ", &[first]).await;
        assert_eq!(of_nobody, None);
        assert_eq!(get_chosen_project(&pool, "Slack", "U0ADA", &[]).await, None);
        let home = resolve_home_member(&pool, None, ChatWorkspace::Slack("T0"), "U0ADA", None);
        assert_eq!(home.await.err(), Some(ChatRefusal::NotConnected));
        Ok(())
    }
}
