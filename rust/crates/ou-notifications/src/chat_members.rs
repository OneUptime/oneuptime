//! Who acts on what somebody does in Slack or Microsoft Teams - a button pressed, a form
//! submitted, a message reacted to or pinned, a command typed - and with what they may do in
//! OneUptime (Node's `WorkspaceActionAuthorization` and `WorkspaceMemberActions`).
//!
//! A workspace signs what it sends, but says nothing of what its person may do in OneUptime.
//! The only link from a chat account to a OneUptime person is the account they connected
//! (`WorkspaceUserAuthToken`), in a project connected to the same workspace. So:
//!
//! - what is asked of a record whose product is switched off on the server is refused before
//!   anything else, whoever asks ([`assert_table_is_on`]);
//! - an account that is not connected in the project is refused, and asked to connect;
//! - a connected account acts as the member it belongs to in the project now: an accepted
//!   membership read from the database rather than from anything kept of it, neither the
//!   project nor the person blocked, with what their teams grant them there and the project's
//!   plan - what the dashboard reads for a request of theirs;
//! - what they change, they change through `PgService` with those props, so it is held to the
//!   rules the API holds them to: their permissions, labels and owners, private records, the
//!   plan, the approval of public notes and the tables' own hooks;
//! - what they are shown - a list, a count, the choices of a form - is read with the same
//!   props, so nobody is shown a record they could not open in OneUptime.
//!
//! A refusal says what is wrong, in words the chat shows the person.

use ou_base_api::pg_auth::props_of_person_in_project;
use ou_base_api::AuthResolver;
use ou_db_pg::record_privacy::{kind_of, should_bypass_record_privacy};
use ou_db_pg::server_products::{is_product_off_message, ServerProducts};
use ou_db_pg::table_permission::refused_column;
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceType};
use ou_db_pg::{
    find_table, is_reference_refusal, CreateBy, DatabaseRequestType, DbError, InteractionProps,
    PgService, PLAN_UNKNOWN_MESSAGE,
};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::blocked_projects::PROJECT_BLOCKED_MESSAGE;
use crate::router::admin_email::USER_BLOCKED_MESSAGE;
use crate::workspace_app_outcomes::{self, SlackRequestWorkspace};

/// `WorkspaceActionAuthorization.NOT_A_PROJECT_MEMBER_MESSAGE`.
pub const NOT_A_PROJECT_MEMBER_MESSAGE: &str = "Your OneUptime account is not a member of this project. Ask a Project Admin to invite you, then try again.";

/// What somebody is told when what they asked for could not be checked: the database could
/// not be read.
pub const TRY_AGAIN_MESSAGE: &str =
    "OneUptime could not check what you may do in this project. Please try again in a minute.";

/// A chat workspace something came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatWorkspace<'a> {
    /// A Slack workspace, by its team id.
    Slack(&'a str),
    /// A Slack request carrying workspace and optional Enterprise organization ids
    /// (`SlackRequestWorkspaceUtil`).
    SlackRequest(&'a SlackRequestWorkspace),
    /// A Microsoft Teams organization, by its tenant id.
    MicrosoftTeams(&'a str),
    /// A Mattermost server team, by its 26-char team id.
    Mattermost(&'a str),
    /// A Matrix homeserver connection, by its stored `workspaceProjectId` (homeserver URL).
    Matrix(&'a str),
}

impl<'a> ChatWorkspace<'a> {
    /// Which chat it is.
    pub const fn kind(self) -> WorkspaceType {
        match self {
            Self::Slack(_) | Self::SlackRequest(_) => WorkspaceType::Slack,
            Self::MicrosoftTeams(_) => WorkspaceType::MicrosoftTeams,
            Self::Mattermost(_) => WorkspaceType::Mattermost,
            Self::Matrix(_) => WorkspaceType::Matrix,
        }
    }

    /// The `workspaceType` its connections are kept under.
    pub fn workspace_type(self) -> &'static str {
        self.kind().as_str()
    }

    /// The primary id a project's connection names it by (`workspaceProjectId`),
    /// or the organization's id for a Slack Enterprise installation (`getScopeId`).
    pub fn id(self) -> &'a str {
        match self {
            Self::Slack(id)
            | Self::MicrosoftTeams(id)
            | Self::Mattermost(id)
            | Self::Matrix(id) => id,
            Self::SlackRequest(req) => {
                let team = req.team_id.trim();
                let enterprise = req.enterprise_id.as_deref().unwrap_or_default().trim();
                if req.is_enterprise_install && !enterprise.is_empty() {
                    enterprise
                } else if !team.is_empty() {
                    team
                } else {
                    enterprise
                }
            }
        }
    }

    /// All `workspaceProjectId` values to look up connections under, primary installation first.
    pub fn connection_ids(self) -> Vec<String> {
        match self {
            Self::Slack(id)
            | Self::MicrosoftTeams(id)
            | Self::Mattermost(id)
            | Self::Matrix(id) => {
                let trimmed = id.trim();
                if trimmed.is_empty() {
                    Vec::new()
                } else {
                    vec![trimmed.to_owned()]
                }
            }
            Self::SlackRequest(req) => workspace_app_outcomes::connection_ids(req),
        }
    }

    /// Its name in a sentence.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Slack(_) | Self::SlackRequest(_) => "Slack",
            Self::MicrosoftTeams(_) => "Microsoft Teams",
            Self::Mattermost(_) => "Mattermost",
            Self::Matrix(_) => "Matrix",
        }
    }
}

/// What somebody whose chat account is not connected in the project is told.
pub fn not_connected_message(workspace: ChatWorkspace<'_>) -> String {
    format!(
        "Please connect your {} account in OneUptime before performing actions.",
        workspace.name()
    )
}

/// The OneUptime member a chat account is connected to, as they act in one project.
#[derive(Debug, Clone)]
pub struct ChatMember {
    /// The project they act in.
    pub project_id: Uuid,
    /// Who they are in OneUptime.
    pub user_id: Uuid,
    /// What they may do there: the props a dashboard request of theirs carries.
    pub props: InteractionProps,
}

/// Why what somebody did in chat was not done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatRefusal {
    /// Their chat account is not connected to a OneUptime account in the project.
    NotConnected,
    /// Anything else about them or the record, in the words they are told.
    Said(String),
    /// Something passing stopped it - the database could not be read, a write failed for a
    /// reason that is no answer about them - in the words that ask them to try again. What
    /// acts on its own, such as a job, tries again itself.
    Unavailable(String),
}

impl ChatRefusal {
    /// What the person is told.
    pub fn text(&self, workspace: ChatWorkspace<'_>) -> String {
        match self {
            Self::NotConnected => not_connected_message(workspace),
            Self::Said(text) | Self::Unavailable(text) => text.clone(),
        }
    }

    fn said(text: impl Into<String>) -> Self {
        Self::Said(text.into())
    }
}

/// A read that failed: the person is asked to try again, the cause logged.
pub(crate) fn unreadable(error: &impl std::fmt::Display) -> ChatRefusal {
    tracing::warn!(%error, "Could not read what somebody in a chat asks for.");
    ChatRefusal::Unavailable(TRY_AGAIN_MESSAGE.to_owned())
}

/// What `user_id` may do in `project_id` now, as the dashboard reads it for a request of
/// theirs (`getProjectMemberProps`): their accepted memberships, read from the database rather
/// than from what is kept of them, since a removal made elsewhere must count at once; neither
/// the project nor they blocked; the permissions their teams grant them there, with the teams
/// themselves for what is owned; and, where billing holds the project to a plan, its plan - a
/// plan that cannot be read refuses, as every request of the project is refused then.
///
/// `auth` reads the plan and the edition; without it the props carry neither, and the plan
/// checks of `PgService` refuse what needs a plan on a server that bills.
pub async fn member_props(
    pool: &PgPool,
    auth: Option<&dyn AuthResolver>,
    project_id: Uuid,
    user_id: Uuid,
) -> Result<InteractionProps, ChatRefusal> {
    let project = project_id.to_string();
    let mut props = props_of_person_in_project(pool, &user_id.to_string(), &project)
        .await
        .map_err(|error| unreadable(&error))?;
    if props.tenant_access(&project).is_none() {
        return Err(ChatRefusal::said(NOT_A_PROJECT_MEMBER_MESSAGE));
    }
    // Asked after membership, so somebody who is not a member is told only that.
    let project_blocked: Option<Option<bool>> = sqlx::query_scalar(
        r#"SELECT "isBlocked" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| unreadable(&e))?;
    match project_blocked {
        None => return Err(ChatRefusal::said(NOT_A_PROJECT_MEMBER_MESSAGE)),
        Some(Some(true)) => return Err(ChatRefusal::said(PROJECT_BLOCKED_MESSAGE)),
        Some(_) => {}
    }
    // Blocking a person ends their sessions; their memberships and chat accounts stay.
    let user_blocked: Option<Option<bool>> = sqlx::query_scalar(
        r#"SELECT "isBlocked" FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| unreadable(&e))?;
    match user_blocked {
        None => return Err(ChatRefusal::said(NOT_A_PROJECT_MEMBER_MESSAGE)),
        Some(Some(true)) => return Err(ChatRefusal::said(USER_BLOCKED_MESSAGE)),
        Some(_) => {}
    }
    if let Some(auth) = auth {
        props.is_enterprise_edition = auth.is_enterprise_edition().await;
        match auth.get_current_plan(&project).await {
            Ok(Some(plan)) => {
                props.current_plan = Some(plan.plan);
                props.is_subscription_unpaid = plan.is_subscription_unpaid;
            }
            Ok(None) => {}
            Err(error) => {
                tracing::error!(
                    error = %error,
                    project_id = %project,
                    "Could not read the plan of a project for a chat action."
                );
                return Err(ChatRefusal::Unavailable(PLAN_UNKNOWN_MESSAGE.to_owned()));
            }
        }
    }
    Ok(props)
}

/// The projects connected to `workspace`, primary installation first and last-updated first.
pub async fn connected_projects(
    pool: &PgPool,
    workspace: ChatWorkspace<'_>,
) -> Result<Vec<Uuid>, ChatRefusal> {
    let ids = workspace.connection_ids();
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows: Vec<Uuid> = if let ChatWorkspace::Mattermost(team_id) = workspace {
        let team_id = team_id.trim();
        let teams_contains = json!([{ "id": team_id }]);
        sqlx::query_scalar(
            r#"SELECT "projectId" FROM "WorkspaceProjectAuthToken"
               WHERE "workspaceType" = 'Mattermost'
                 AND "deletedAt" IS NULL
                 AND (
                     "workspaceProjectId" = $1
                     OR "miscData"->>'teamId' = $1
                     OR COALESCE("miscData"->'teams', '[]'::jsonb) @> $2::jsonb
                 )
               ORDER BY ("workspaceProjectId" = $1) DESC, "updatedAt" DESC"#,
        )
        .bind(team_id)
        .bind(teams_contains)
        .fetch_all(pool)
        .await
        .map_err(|e| unreadable(&e))?
    } else {
        sqlx::query_scalar(
            r#"SELECT "projectId" FROM "WorkspaceProjectAuthToken"
               WHERE "workspaceType" = $1
                 AND "workspaceProjectId" = ANY($2)
                 AND "deletedAt" IS NULL
               ORDER BY array_position($2::text[], "workspaceProjectId"), "updatedAt" DESC"#,
        )
        .bind(workspace.workspace_type())
        .bind(&ids)
        .fetch_all(pool)
        .await
        .map_err(|e| unreadable(&e))?
    };
    let mut projects: Vec<Uuid> = Vec::with_capacity(rows.len());
    for pid in rows {
        if !projects.contains(&pid) {
            projects.push(pid);
        }
    }
    Ok(projects)
}

/// The OneUptime account `chat_user_id` connected in `project_id`, if any.
async fn connected_account(
    pool: &PgPool,
    workspace: ChatWorkspace<'_>,
    project_id: Uuid,
    chat_user_id: &str,
) -> Result<Option<Uuid>, ChatRefusal> {
    if chat_user_id.trim().is_empty() {
        return Ok(None);
    }
    sqlx::query_scalar(
        r#"SELECT "userId" FROM "WorkspaceUserAuthToken"
           WHERE "projectId" = $1 AND "workspaceType" = $2 AND "workspaceUserId" = $3
             AND "createdByUserId" IS NULL AND "deletedAt" IS NULL AND "userId" IS NOT NULL
           ORDER BY "updatedAt" DESC LIMIT 1"#,
    )
    .bind(project_id)
    .bind(workspace.workspace_type())
    .bind(chat_user_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| unreadable(&e))
}

/// The member `chat_user_id` is in `project_id`, which must be a project connected to
/// `workspace`.
pub async fn member_in_project(
    pool: &PgPool,
    auth: Option<&dyn AuthResolver>,
    workspace: ChatWorkspace<'_>,
    project_id: Uuid,
    chat_user_id: &str,
) -> Result<ChatMember, ChatRefusal> {
    if !connected_projects(pool, workspace)
        .await?
        .contains(&project_id)
    {
        return Err(ChatRefusal::NotConnected);
    }
    member_of_connected(pool, auth, workspace, project_id, chat_user_id).await
}

/// The same, of a project that is known to be connected to `workspace`.
pub(crate) async fn member_of_connected(
    pool: &PgPool,
    auth: Option<&dyn AuthResolver>,
    workspace: ChatWorkspace<'_>,
    project_id: Uuid,
    chat_user_id: &str,
) -> Result<ChatMember, ChatRefusal> {
    let Some(user_id) = connected_account(pool, workspace, project_id, chat_user_id).await? else {
        return Err(ChatRefusal::NotConnected);
    };
    let props = member_props(pool, auth, project_id, user_id).await?;
    Ok(ChatMember {
        project_id,
        user_id,
        props,
    })
}

/// What somebody is in the projects their chat account is connected in, in the order these
/// projects were connected to the workspace.
#[derive(Debug, Default)]
pub(crate) struct Memberships {
    pub(crate) members: Vec<ChatMember>,
    /// The projects they may do nothing in, and why.
    pub(crate) refused: Vec<(Uuid, ChatRefusal)>,
}

/// Where `chat_user_id` is a member, of `projects` connected to `workspace`.
pub(crate) async fn memberships(
    pool: &PgPool,
    auth: Option<&dyn AuthResolver>,
    workspace: ChatWorkspace<'_>,
    projects: &[Uuid],
    chat_user_id: &str,
) -> Result<Memberships, ChatRefusal> {
    let mut found = Memberships::default();
    let chat_user_id = chat_user_id.trim();
    if chat_user_id.is_empty() || projects.is_empty() {
        return Ok(found);
    }
    let accounts: Vec<(Uuid, Uuid)> = sqlx::query_as(
        r#"SELECT "projectId", "userId" FROM (
               SELECT DISTINCT ON (u."projectId") u."projectId", u."userId",
                      (SELECT MIN(p."createdAt") FROM "WorkspaceProjectAuthToken" p
                       WHERE p."projectId" = u."projectId"
                         AND p."workspaceType" = u."workspaceType"
                         AND p."deletedAt" IS NULL) AS "connectedAt"
               FROM "WorkspaceUserAuthToken" u
               WHERE u."projectId" = ANY($1) AND u."workspaceType" = $2
                 AND u."workspaceUserId" = $3 AND u."createdByUserId" IS NULL
                 AND u."deletedAt" IS NULL AND u."userId" IS NOT NULL
               ORDER BY u."projectId", u."updatedAt" DESC
           ) AS "account"
           ORDER BY "connectedAt", "projectId""#,
    )
    .bind(projects)
    .bind(workspace.workspace_type())
    .bind(chat_user_id)
    .fetch_all(pool)
    .await
    .map_err(|e| unreadable(&e))?;
    for (project_id, user_id) in accounts {
        match member_props(pool, auth, project_id, user_id).await {
            Ok(props) => found.members.push(ChatMember {
                project_id,
                user_id,
                props,
            }),
            Err(refusal) => found.refused.push((project_id, refusal)),
        }
    }
    Ok(found)
}

/// The member `chat_user_id` is in the first of the projects connected to `workspace` that has
/// them, for what is the same in each of them, such as a hello. What is done in a project is
/// done in the one it is for ([`crate::chat_project::member_of_request`]). When none lets them
/// act, what the first said.
pub(crate) async fn member_in_workspace(
    pool: &PgPool,
    auth: Option<&dyn AuthResolver>,
    workspace: ChatWorkspace<'_>,
    chat_user_id: &str,
) -> Result<ChatMember, ChatRefusal> {
    let projects = connected_projects(pool, workspace).await?;
    let found = memberships(pool, auth, workspace, &projects, chat_user_id).await?;
    let refusal = found.refused.into_iter().next();
    let refusal = refusal.map_or(ChatRefusal::NotConnected, |(_, refusal)| refusal);
    found.members.into_iter().next().ok_or(refusal)
}

/// A kind of record a chat action is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatRecordKind {
    /// An incident.
    Incident,
    /// An alert.
    Alert,
    /// An incident episode.
    IncidentEpisode,
    /// An alert episode.
    AlertEpisode,
    /// A scheduled maintenance event.
    ScheduledMaintenance,
    /// A security case.
    SecurityCase,
}

impl ChatRecordKind {
    /// The kind whose records `table` keeps.
    pub fn of_table(table: &str) -> Option<Self> {
        [
            Self::Incident,
            Self::Alert,
            Self::IncidentEpisode,
            Self::AlertEpisode,
            Self::ScheduledMaintenance,
            Self::SecurityCase,
        ]
        .into_iter()
        .find(|kind| kind.table() == table)
    }

    /// Its table.
    pub const fn table(self) -> &'static str {
        match self {
            Self::Incident => "Incident",
            Self::Alert => "Alert",
            Self::IncidentEpisode => "IncidentEpisode",
            Self::AlertEpisode => "AlertEpisode",
            Self::ScheduledMaintenance => "ScheduledMaintenance",
            Self::SecurityCase => "SecurityCase",
        }
    }

    /// The same, as the channels of records name it.
    pub(crate) const fn event_type(self) -> WorkspaceEventType {
        match self {
            Self::Incident => WorkspaceEventType::Incident,
            Self::Alert => WorkspaceEventType::Alert,
            Self::IncidentEpisode => WorkspaceEventType::IncidentEpisode,
            Self::AlertEpisode => WorkspaceEventType::AlertEpisode,
            Self::ScheduledMaintenance => WorkspaceEventType::ScheduledMaintenance,
            Self::SecurityCase => WorkspaceEventType::SecurityCase,
        }
    }

    /// How a sentence names one.
    pub const fn noun(self) -> &'static str {
        match self {
            Self::Incident => "incident",
            Self::Alert => "alert",
            Self::IncidentEpisode => "incident episode",
            Self::AlertEpisode => "alert episode",
            Self::ScheduledMaintenance => "scheduled maintenance event",
            Self::SecurityCase => "security case",
        }
    }

    /// The column its state timeline, its notes and its other parts name it by.
    pub const fn key(self) -> &'static str {
        match self {
            Self::Incident => "incidentId",
            Self::Alert => "alertId",
            Self::IncidentEpisode => "incidentEpisodeId",
            Self::AlertEpisode => "alertEpisodeId",
            Self::ScheduledMaintenance => "scheduledMaintenanceId",
            Self::SecurityCase => "securityCaseId",
        }
    }

    /// The project of the record `$1`, read as OneUptime: only to tell which project a press
    /// is about; nothing of it is told before the member is known.
    const fn project_sql(self) -> &'static str {
        match self {
            Self::Incident => {
                r#"SELECT "projectId" FROM "Incident" WHERE "_id" = $1 AND "deletedAt" IS NULL"#
            }
            Self::Alert => {
                r#"SELECT "projectId" FROM "Alert" WHERE "_id" = $1 AND "deletedAt" IS NULL"#
            }
            Self::IncidentEpisode => {
                r#"SELECT "projectId" FROM "IncidentEpisode" WHERE "_id" = $1 AND "deletedAt" IS NULL"#
            }
            Self::AlertEpisode => {
                r#"SELECT "projectId" FROM "AlertEpisode" WHERE "_id" = $1 AND "deletedAt" IS NULL"#
            }
            Self::ScheduledMaintenance => {
                r#"SELECT "projectId" FROM "ScheduledMaintenance" WHERE "_id" = $1 AND "deletedAt" IS NULL"#
            }
            Self::SecurityCase => {
                r#"SELECT "projectId" FROM "SecurityCase" WHERE "_id" = $1 AND "deletedAt" IS NULL"#
            }
        }
    }

    /// Whether the record `$1` is private (only incidents, alerts and their episodes can be).
    const fn is_private_sql(self) -> Option<&'static str> {
        match self {
            Self::Incident => Some(r#"SELECT "isPrivate" FROM "Incident" WHERE "_id" = $1"#),
            Self::Alert => Some(r#"SELECT "isPrivate" FROM "Alert" WHERE "_id" = $1"#),
            Self::IncidentEpisode => {
                Some(r#"SELECT "isPrivate" FROM "IncidentEpisode" WHERE "_id" = $1"#)
            }
            Self::AlertEpisode => {
                Some(r#"SELECT "isPrivate" FROM "AlertEpisode" WHERE "_id" = $1"#)
            }
            Self::ScheduledMaintenance | Self::SecurityCase => None,
        }
    }
}

/// What a record that is not there is answered with (`getNotFoundReason`).
pub fn not_found_refusal(kind: ChatRecordKind, action: &str) -> ChatRefusal {
    ChatRefusal::Said(format!(
        "Could not {action}: the {} was not found. It may have been deleted.",
        kind.noun()
    ))
}

/// The project of a record that is not deleted, read as OneUptime.
pub async fn project_of_record(
    pool: &PgPool,
    kind: ChatRecordKind,
    record_id: Uuid,
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar(kind.project_sql())
        .bind(record_id)
        .fetch_optional(pool)
        .await
}

/// Refuses what is asked in a chat of a record in `table_name` while its product is switched off
/// on the server, in the words the Dashboard and the API use (Node's `WorkspaceProductRefusal`).
/// It is asked before anything is read, so nobody is asked to connect an account first.
pub async fn assert_table_is_on(
    products: Option<&ServerProducts>,
    table_name: &str,
) -> Result<(), ChatRefusal> {
    let Some(products) = products else {
        return Ok(());
    };
    let is_on = products.assert_record_table_is_on(table_name).await;
    is_on.map_err(|off| ChatRefusal::Said(off.to_string()))
}

/// The member `chat_user_id` acts as on the record `record_id` of `kind`: in the record's own
/// project, which must be connected to `workspace` - a button acts in the project of the record
/// it is about. A record that is gone, or of a project this workspace is not connected to, is
/// answered as not found, so a press tells nothing of another project. While the records' product
/// is off, that is what everybody is told.
pub async fn member_for_record(
    pool: &PgPool,
    auth: Option<&dyn AuthResolver>,
    products: Option<&ServerProducts>,
    workspace: ChatWorkspace<'_>,
    chat_user_id: &str,
    (kind, record_id): (ChatRecordKind, Uuid),
    action: &str,
) -> Result<ChatMember, ChatRefusal> {
    assert_table_is_on(products, kind.table()).await?;
    let project_id = project_of_record(pool, kind, record_id).await;
    let Some(project_id) = project_id.map_err(|e| unreadable(&e))? else {
        return Err(not_found_refusal(kind, action));
    };
    if !connected_projects(pool, workspace)
        .await?
        .contains(&project_id)
    {
        return Err(not_found_refusal(kind, action));
    }
    member_of_connected(pool, auth, workspace, project_id, chat_user_id).await
}

/// What an action on a table this build does not know is answered with.
fn missing_table(table_name: &str, action: &str) -> ChatRefusal {
    tracing::error!(
        table = table_name,
        "A chat action names a table this build does not know."
    );
    ChatRefusal::Said(format!("Could not {action}. Please try again in a minute."))
}

/// A select of `columns`, with the record's id.
fn select_of(columns: &[&str]) -> Map<String, Value> {
    let mut select = Map::new();
    select.insert("_id".to_owned(), Value::Bool(true));
    for column in columns {
        select.insert((*column).to_owned(), Value::Bool(true));
    }
    select
}

/// The record `record_id` of `kind` as `member` reads it, with `columns`: in their project,
/// under their labels, owners and blocks, a private one only when they may see it. Refused,
/// in the words the chats use (`getUnreadableRefusal`), when they may not: the permission they
/// lack, a private record, one their access does not include. `action` completes "You do not
/// have permission to ...".
pub async fn read_as_member(
    service: &PgService,
    pool: &PgPool,
    member: &ChatMember,
    kind: ChatRecordKind,
    record_id: Uuid,
    columns: &[&str],
    action: &str,
) -> Result<Map<String, Value>, ChatRefusal> {
    let Some(table) = find_table(kind.table()) else {
        return Err(missing_table(kind.table(), action));
    };
    let mut query = Map::new();
    query.insert("_id".to_owned(), json!(record_id.to_string()));
    query.insert("projectId".to_owned(), json!(member.project_id.to_string()));
    let select = select_of(columns);
    match service
        .find_by(
            table,
            query,
            Some(&select),
            None,
            0,
            1,
            &member.props,
            false,
        )
        .await
    {
        Ok(found) => {
            if let Some(row) = found.rows.into_iter().next() {
                return Ok(row);
            }
        }
        Err(DbError::NotAuthorized(message)) => {
            return Err(ChatRefusal::Said(format!(
                "You do not have permission to {action}. {message}"
            )))
        }
        Err(DbError::PaymentRequired(message)) => return Err(ChatRefusal::Said(message)),
        Err(error) => return Err(failed(&error, action)),
    }
    Err(unreadable_refusal(pool, member, kind, record_id, action).await)
}

/// Why `member` could not read a record that is in their project (`getUnreadableRefusal`): it
/// is private and they are none of its owners, or their access does not include it - limited
/// to some labels, or to what they or their teams own. Only whether it is private and who owns
/// it are read, as OneUptime: nothing of the record is told.
async fn unreadable_refusal(
    pool: &PgPool,
    member: &ChatMember,
    kind: ChatRecordKind,
    record_id: Uuid,
    action: &str,
) -> ChatRefusal {
    let noun = kind.noun();
    if let (Some(sql), Some(private_kind)) = (kind.is_private_sql(), kind_of(kind.table())) {
        if !should_bypass_record_privacy(&member.props) {
            let is_private: Option<Option<bool>> = sqlx::query_scalar(sql)
                .bind(record_id)
                .fetch_optional(pool)
                .await
                .unwrap_or_default();
            if is_private.flatten() == Some(true) {
                let owners = format!(
                    r#"SELECT (EXISTS (SELECT 1 FROM "{users}" WHERE "{key}" = $1 AND "userId" = $2 AND "deletedAt" IS NULL)
                        OR EXISTS (SELECT 1 FROM "{teams}" WHERE "{key}" = $1 AND "teamId" = ANY($3) AND "deletedAt" IS NULL))"#,
                    users = private_kind.owner_user_table,
                    teams = private_kind.owner_team_table,
                    key = private_kind.key,
                );
                let team_ids: Vec<Uuid> = member
                    .props
                    .user_team_ids
                    .iter()
                    .filter_map(|id| Uuid::try_parse(id).ok())
                    .collect();
                let is_owner: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(owners))
                    .bind(record_id)
                    .bind(member.user_id)
                    .bind(&team_ids)
                    .fetch_one(pool)
                    .await
                    .unwrap_or(false);
                if !is_owner {
                    return ChatRefusal::Said(format!(
                        "You do not have permission to {action}: this {noun} is private, so only its owners, Project Owners and Project Admins can see it. Ask one of them to add you as an owner."
                    ));
                }
            }
        }
    }
    ChatRefusal::Said(format!(
        "You do not have permission to {action}: your access in this project does not include this {noun}. Ask a Project Admin for access to it."
    ))
}

/// A write that failed for a reason that is no answer about the person: logged, and the
/// person asked to try again.
fn failed(error: &DbError, action: &str) -> ChatRefusal {
    tracing::error!(error = %error, "A chat action failed.");
    ChatRefusal::Unavailable(format!("Could not {action}. Please try again in a minute."))
}

/// What whoever sent a form is told when something picked in it is not in the project, or not any
/// more (Node's `MICROSOFT_TEAMS_UNAVAILABLE_REFERENCE_MESSAGE`).
const PICK_IT_AGAIN: &str = "One of the values you picked (a monitor, label, on-call policy, severity or status) is not available in this project any more. Please pick it again.";

/// What a refused write tells the person who asked for it. A column they may not write is bad
/// data to the API; to somebody who pressed a button it is a permission they lack.
pub fn write_refusal(error: DbError, action: &str) -> ChatRefusal {
    let is_column_refused = refused_column(&error).is_some();
    let lacks_permission = |message: String| {
        ChatRefusal::Said(format!("You do not have permission to {action}. {message}"))
    };
    match error {
        DbError::BadData(message) if is_reference_refusal(&message) => {
            ChatRefusal::Said(format!("Could not {action}: {PICK_IT_AGAIN}"))
        }
        DbError::BadData(message) if is_column_refused => lacks_permission(message),
        // A product that is off is no permission they lack.
        DbError::Forbidden(message) if is_product_off_message(&message) => {
            ChatRefusal::Said(message)
        }
        DbError::NotAuthorized(message) | DbError::Forbidden(message) => lacks_permission(message),
        DbError::PaymentRequired(message) => ChatRefusal::Said(message),
        DbError::BadData(message) | DbError::NotFound(message) | DbError::Conflict(message) => {
            ChatRefusal::Said(format!("Could not {action}: {message}"))
        }
        other => failed(&other, action),
    }
}

/// Creates a `table_name` row of `data` in the member's project, as the member: through
/// `PgService` with their props, so it is held to their permissions, the plan, private records,
/// approvals and the table's hooks, as the same row made in the dashboard is. The row as it
/// was saved, or why not, in the words the chat tells them.
///
/// `server_set` are columns OneUptime itself writes on the row - which chat message a note
/// was saved from - after the member's own columns are checked.
pub async fn create_as_member(
    service: &PgService,
    member: &ChatMember,
    table_name: &str,
    data: Map<String, Value>,
    server_set: Map<String, Value>,
    action: &str,
) -> Result<Map<String, Value>, ChatRefusal> {
    let mut create_by = CreateBy::new(data, member.props.clone());
    create_by.server_set_columns = server_set;
    create_with(service, member, table_name, create_by, action).await
}

/// [`create_as_member`], with all that a create can carry beside its row.
pub(crate) async fn create_with(
    service: &PgService,
    member: &ChatMember,
    table_name: &str,
    mut create_by: CreateBy,
    action: &str,
) -> Result<Map<String, Value>, ChatRefusal> {
    let Some(table) = find_table(table_name) else {
        return Err(missing_table(table_name, action));
    };
    let project_id = json!(member.project_id.to_string());
    create_by.data.insert("projectId".to_owned(), project_id);
    service
        .create_with(table, create_by)
        .await
        .map(|created| created.record)
        .map_err(|error| write_refusal(error, action))
}

/// Whether the member may create a `table_name` row of `data` in their project, asked without
/// making it (`checkCallerMayCreate`): for a form that should not be opened for somebody who
/// could not save it.
pub async fn assert_may_create(
    service: &PgService,
    member: &ChatMember,
    table_name: &str,
    mut data: Map<String, Value>,
    action: &str,
) -> Result<(), ChatRefusal> {
    let Some(table) = find_table(table_name) else {
        return Err(missing_table(table_name, action));
    };
    data.insert("projectId".to_owned(), json!(member.project_id.to_string()));
    service
        .check_caller_may_create(table, data, &member.props)
        .await
        .map_err(|error| write_refusal(error, action))
}

/// Whether the member may change the columns of `data` in the `table_name` row `id`, asked
/// without changing them: for a form that should not be opened for somebody who could not save it.
pub(crate) async fn assert_may_update(
    service: &PgService,
    member: &ChatMember,
    table_name: &str,
    id: Uuid,
    data: &Map<String, Value>,
    action: &str,
) -> Result<(), ChatRefusal> {
    let Some(table) = find_table(table_name) else {
        return Err(missing_table(table_name, action));
    };
    let by_id = Map::from_iter([("_id".to_owned(), json!(id.to_string()))]);
    service
        .rbac()
        .check_update_permission(table, &by_id, data, &member.props)
        .map_err(|error| write_refusal(error, action))?;
    let reached = service
        .find_one_updatable_by_id(table, id, &select_of(&[]), &member.props)
        .await
        .map_err(|error| write_refusal(error, action))?;
    match reached {
        Some(_) => Ok(()),
        None => {
            let update = DatabaseRequestType::Update;
            Err(unwritten(service, member, table_name, id, update, action).await)
        }
    }
}

/// Changes the `table_name` row `id` to `data`, as the member: held to what the same change made
/// in the dashboard is held to. Why not, in the words the chat tells them.
pub(crate) async fn update_as_member(
    service: &PgService,
    member: &ChatMember,
    table_name: &str,
    id: Uuid,
    data: Map<String, Value>,
    action: &str,
) -> Result<(), ChatRefusal> {
    let Some(table) = find_table(table_name) else {
        return Err(missing_table(table_name, action));
    };
    let changed = service
        .update_one_by_id(table, id, data, None, &member.props)
        .await
        .map_err(|error| write_refusal(error, action))?;
    if changed == 0 {
        let update = DatabaseRequestType::Update;
        return Err(unwritten(service, member, table_name, id, update, action).await);
    }
    Ok(())
}

/// Deletes the `table_name` row `id`, as the member. Why not, in the words the chat tells them.
pub(crate) async fn delete_as_member(
    service: &PgService,
    member: &ChatMember,
    table_name: &str,
    id: Uuid,
    action: &str,
) -> Result<(), ChatRefusal> {
    let Some(table) = find_table(table_name) else {
        return Err(missing_table(table_name, action));
    };
    let deleted = service
        .delete_one_by_id(table, id, false, &member.props)
        .await
        .map_err(|error| write_refusal(error, action))?;
    if deleted == 0 {
        let delete = DatabaseRequestType::Delete;
        return Err(unwritten(service, member, table_name, id, delete, action).await);
    }
    Ok(())
}

/// Why a write of the row `id` changed nothing: it is gone, or out of the member's reach.
async fn unwritten(
    service: &PgService,
    member: &ChatMember,
    table_name: &str,
    id: Uuid,
    write: DatabaseRequestType,
    action: &str,
) -> ChatRefusal {
    let Some(table) = find_table(table_name) else {
        return missing_table(table_name, action);
    };
    let why = service
        .get_unwritten_by_id_error(table, id, &member.props, write)
        .await;
    match why {
        DbError::NotAuthorized(why) => ChatRefusal::Said(format!("Could not {action}: {why}")),
        why => write_refusal(why, action),
    }
}

/// How many `table_name` rows matching `query` the member may read in their project; a read
/// they are refused counts none (`countReadable`).
pub async fn count_readable(
    service: &PgService,
    member: &ChatMember,
    table_name: &str,
    mut query: Map<String, Value>,
) -> u64 {
    let Some(table) = find_table(table_name) else {
        return 0;
    };
    query.insert("projectId".to_owned(), json!(member.project_id.to_string()));
    match service
        .count_by(table, query, None, &member.props, false)
        .await
    {
        Ok(counted) => counted.count,
        Err(DbError::NotAuthorized(_) | DbError::PaymentRequired(_)) => 0,
        Err(error) => {
            tracing::warn!(error = %error, table = table_name, "Could not count what a chat member may read.");
            0
        }
    }
}

/// The `table_name` rows matching `query` the member may read in their project, with `select`,
/// in `sort` order, at most `limit`; a read they are refused finds none (`findReadable`).
pub(crate) async fn try_find_readable(
    service: &PgService,
    member: &ChatMember,
    table_name: &str,
    query: Map<String, Value>,
    select: &Map<String, Value>,
    sort: &Map<String, Value>,
    limit: u32,
) -> Result<Vec<Map<String, Value>>, DbError> {
    let found = find_if_allowed(service, member, table_name, query, select, sort, limit).await?;
    Ok(found.unwrap_or_default())
}

/// The same; none when the member may read no row of the table.
pub(crate) async fn find_if_allowed(
    service: &PgService,
    member: &ChatMember,
    table_name: &str,
    query: Map<String, Value>,
    select: &Map<String, Value>,
    sort: &Map<String, Value>,
    limit: u32,
) -> Result<Option<Vec<Map<String, Value>>>, DbError> {
    match find_as_member(service, member, table_name, query, select, sort, limit).await {
        Ok(rows) => Ok(Some(rows)),
        Err(DbError::NotAuthorized(_) | DbError::PaymentRequired(_)) => Ok(None),
        Err(error) => Err(error),
    }
}

/// The same; why not, when the member may read no row of the table.
pub(crate) async fn find_as_member(
    service: &PgService,
    member: &ChatMember,
    table_name: &str,
    mut query: Map<String, Value>,
    select: &Map<String, Value>,
    sort: &Map<String, Value>,
    limit: u32,
) -> Result<Vec<Map<String, Value>>, DbError> {
    let table = find_table(table_name)
        .ok_or_else(|| DbError::Database(format!("{table_name} is not in the schema")))?;
    query.insert("projectId".to_owned(), json!(member.project_id.to_string()));
    service
        .find_by(
            table,
            query,
            Some(select),
            Some(sort),
            0,
            limit,
            &member.props,
            false,
        )
        .await
        .map(|found| found.rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_pg::refusal_message;
    use ou_db_pg::server_products::{
        product_off_message, OffProduct, ProductKey, ServerProductOffReason,
    };
    use std::sync::Arc;

    #[test]
    fn a_refusal_names_the_workspace_to_connect() {
        assert_eq!(
            ChatRefusal::NotConnected.text(ChatWorkspace::Slack("T1")),
            "Please connect your Slack account in OneUptime before performing actions."
        );
        assert_eq!(
            ChatRefusal::NotConnected.text(ChatWorkspace::MicrosoftTeams("tenant")),
            "Please connect your Microsoft Teams account in OneUptime before performing actions."
        );
        assert_eq!(
            ChatRefusal::Said("No.".to_owned()).text(ChatWorkspace::Slack("T1")),
            "No."
        );
    }

    #[test]
    fn a_refused_write_says_what_was_refused() {
        assert_eq!(
            write_refusal(
                DbError::NotAuthorized("You need one of these permissions: ProjectMember.".to_owned()),
                "acknowledge this incident"
            ),
            ChatRefusal::Said(
                "You do not have permission to acknowledge this incident. You need one of these permissions: ProjectMember.".to_owned()
            )
        );
        assert_eq!(
            write_refusal(
                DbError::BadData("The incident is in this state already.".to_owned()),
                "acknowledge this incident"
            ),
            ChatRefusal::Said(
                "Could not acknowledge this incident: The incident is in this state already."
                    .to_owned()
            )
        );
        // A column their role may not write is a permission they lack too.
        let column = "User is not allowed to update on incidentSeverityId column of Incident. You need one of these permissions: Project Owner.";
        assert_eq!(
            write_refusal(
                DbError::BadData(column.to_owned()),
                "change the severity of this incident"
            ),
            ChatRefusal::Said(format!(
                "You do not have permission to change the severity of this incident. {column}"
            ))
        );
        // The API names the record by its id. Who picked it from a list never saw one.
        let gone = refusal_message(Some("incident"), &[r#"Monitors "6f1c3a8e""#.to_owned()]);
        assert_eq!(
            write_refusal(DbError::BadData(gone), "declare the incident"),
            ChatRefusal::Said(
                "Could not declare the incident: One of the values you picked (a monitor, label, on-call policy, severity or status) is not available in this project any more. Please pick it again.".to_owned()
            )
        );
        // No permission is missing while the product is off: its own words say it all.
        let off = product_off_message(OffProduct {
            product: ProductKey::Incidents,
            reason: ServerProductOffReason::SwitchedOff,
        });
        assert_eq!(
            write_refusal(DbError::Forbidden(off.clone()), "acknowledge this incident"),
            ChatRefusal::Said(off)
        );
        assert_eq!(
            write_refusal(
                DbError::Forbidden("Not from here.".to_owned()),
                "acknowledge this incident"
            ),
            ChatRefusal::Said(
                "You do not have permission to acknowledge this incident. Not from here."
                    .to_owned()
            )
        );
        // Something passing is no answer about the person: they are asked to try again, and
        // what acts on its own tries again itself.
        assert_eq!(
            write_refusal(
                DbError::Database("connection reset".to_owned()),
                "acknowledge this incident"
            ),
            ChatRefusal::Unavailable(
                "Could not acknowledge this incident. Please try again in a minute.".to_owned()
            )
        );
        assert_eq!(
            ChatRefusal::Unavailable(TRY_AGAIN_MESSAGE.to_owned())
                .text(ChatWorkspace::MicrosoftTeams("tenant")),
            TRY_AGAIN_MESSAGE
        );
    }

    #[test]
    fn a_record_that_is_not_there_is_not_found() {
        assert_eq!(
            not_found_refusal(ChatRecordKind::AlertEpisode, "resolve this alert episode"),
            ChatRefusal::Said(
                "Could not resolve this alert episode: the alert episode was not found. It may have been deleted."
                    .to_owned()
            )
        );
    }

    #[tokio::test]
    async fn chat_members_record_kinds_blocked_states_missing_table_and_payment_errors(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // ChatRecordKind metadata across all variants
        for kind in [
            ChatRecordKind::Incident,
            ChatRecordKind::Alert,
            ChatRecordKind::IncidentEpisode,
            ChatRecordKind::AlertEpisode,
            ChatRecordKind::ScheduledMaintenance,
            ChatRecordKind::SecurityCase,
        ] {
            assert!(!kind.table().is_empty());
            assert!(!kind.noun().is_empty());
            assert!(!kind.key().is_empty());
            assert!(!kind.project_sql().is_empty());
            let _ = kind.is_private_sql();
        }

        // write_refusal PaymentRequired + missing_table
        assert_eq!(
            write_refusal(DbError::PaymentRequired("Upgrade plan.".to_owned()), "ack"),
            ChatRefusal::Said("Upgrade plan.".to_owned())
        );
        assert!(missing_table("NoSuchTable", "ack")
            .text(ChatWorkspace::Slack("T1"))
            .contains("Could not ack"));

        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let svc = Arc::new(ou_db_pg::PgService::new(
            Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::default(),
        ));

        // Blank workspace / user IDs return empty / None / NotConnected
        assert!(connected_projects(&pool, ChatWorkspace::Slack("   "))
            .await
            .map_err(|r| r.text(ChatWorkspace::Slack("T1")))?
            .is_empty());
        assert!(
            connected_account(&pool, ChatWorkspace::Slack("T1"), Uuid::new_v4(), "   ")
                .await
                .map_err(|r| r.text(ChatWorkspace::Slack("T1")))?
                .is_none()
        );
        assert!(matches!(
            member_in_workspace(&pool, None, ChatWorkspace::Slack("T1"), "   ").await,
            Err(ChatRefusal::NotConnected)
        ));

        // Blocked project & blocked user checks via member_props
        let project_id = Uuid::new_v4();
        let user_id = Uuid::new_v4();
        let team_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "isBlocked", "createdAt", "updatedAt", "version")
               VALUES ($1, 'Blocked Proj', $2, TRUE, NOW(), NOW(), 1)"#,
        )
        .bind(project_id)
        .bind(format!("bp-{}", project_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "name", "email", "slug", "isBlocked", "createdAt", "updatedAt", "version")
               VALUES ($1, 'Blocked User', 'b@cm.test', $2, TRUE, NOW(), NOW(), 1)"#,
        )
        .bind(user_id)
        .bind(format!("u-{}", user_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'Ops', $3, NOW(), NOW(), 1)"#,
        )
        .bind(team_id)
        .bind(project_id)
        .bind(format!("t-{}", team_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(team_id)
        .bind(user_id)
        .execute(&pool)
        .await?;

        assert_eq!(
            member_props(&pool, None, project_id, user_id).await.err(),
            Some(ChatRefusal::said(PROJECT_BLOCKED_MESSAGE))
        );
        assert_eq!(
            member_props(&pool, None, Uuid::new_v4(), user_id)
                .await
                .err(),
            Some(ChatRefusal::said(NOT_A_PROJECT_MEMBER_MESSAGE))
        );

        sqlx::query(r#"UPDATE "Project" SET "isBlocked" = FALSE WHERE "_id" = $1"#)
            .bind(project_id)
            .execute(&pool)
            .await?;
        assert_eq!(
            member_props(&pool, None, project_id, user_id).await.err(),
            Some(ChatRefusal::said(USER_BLOCKED_MESSAGE))
        );
        assert_eq!(
            member_props(&pool, None, project_id, Uuid::new_v4())
                .await
                .err(),
            Some(ChatRefusal::said(NOT_A_PROJECT_MEMBER_MESSAGE))
        );
        sqlx::query(r#"UPDATE "User" SET "deletedAt" = NOW() WHERE "_id" = $1"#)
            .bind(user_id)
            .execute(&pool)
            .await?;
        assert_eq!(
            member_props(&pool, None, project_id, user_id).await.err(),
            Some(ChatRefusal::said(NOT_A_PROJECT_MEMBER_MESSAGE))
        );
        sqlx::query(r#"UPDATE "Project" SET "deletedAt" = NOW() WHERE "_id" = $1"#)
            .bind(project_id)
            .execute(&pool)
            .await?;
        assert_eq!(
            member_props(&pool, None, project_id, user_id).await.err(),
            Some(ChatRefusal::said(NOT_A_PROJECT_MEMBER_MESSAGE))
        );

        // Missing record across IncidentEpisode, AlertEpisode, SecurityCase
        for kind in [
            ChatRecordKind::IncidentEpisode,
            ChatRecordKind::AlertEpisode,
            ChatRecordKind::SecurityCase,
        ] {
            let res = member_for_record(
                &pool,
                None,
                None,
                ChatWorkspace::Slack("T1"),
                "U1",
                (kind, Uuid::new_v4()),
                "open",
            )
            .await;
            assert!(res.is_err());
        }

        // Nothing is read from or written to a table there is none of.
        let member = ChatMember {
            user_id,
            project_id,
            props: InteractionProps::default(),
        };
        assert_eq!(
            count_readable(&svc, &member, "NoSuchTable", Map::new()).await,
            0
        );
        assert!(try_find_readable(
            &svc,
            &member,
            "NoSuchTable",
            Map::new(),
            &select_of(&["_id"]),
            &Map::new(),
            5,
        )
        .await
        .is_err());
        assert!(
            create_as_member(&svc, &member, "NoSuchTable", Map::new(), Map::new(), "crt")
                .await
                .is_err()
        );
        assert!(
            assert_may_create(&svc, &member, "NoSuchTable", Map::new(), "crt")
                .await
                .is_err()
        );

        // read_as_member NotAuthorized (tenant permissions present but empty) & unreadable_refusal non-private fallback
        let unauth_member = ChatMember {
            user_id,
            project_id,
            props: InteractionProps {
                user_id: Some(user_id.to_string()),
                tenant_id: Some(project_id.to_string()),
                user_tenant_access_permission: std::collections::HashMap::from([(
                    project_id.to_string(),
                    ou_db_pg::UserTenantAccessPermission {
                        is_sso_sign_in_awaited: false,
                        permissions: Vec::new(),
                    },
                )]),
                ..InteractionProps::default()
            },
        };
        let err_unauth = read_as_member(
            &svc,
            &pool,
            &unauth_member,
            ChatRecordKind::Incident,
            Uuid::new_v4(),
            &["_id"],
            "view this incident",
        )
        .await;
        assert!(
            matches!(err_unauth, Err(ChatRefusal::Said(msg)) if msg.contains("do not have permission"))
        );
        let fallback_refusal = unreadable_refusal(
            &pool,
            &member,
            ChatRecordKind::Incident,
            Uuid::new_v4(),
            "view this incident",
        )
        .await;
        assert!(matches!(
            fallback_refusal,
            ChatRefusal::Said(msg) if msg.contains("your access in this project does not include")
        ));

        Ok(())
    }

    #[tokio::test]
    async fn connected_account_and_memberships_ignore_links_with_a_creator(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project = Uuid::new_v4();
        let typed_user = Uuid::new_v4();
        let signed_user = Uuid::new_v4();
        let team = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'Chat Members', $2, NOW(), NOW(), 1)"#,
        )
        .bind(project)
        .bind(format!("cm-{}", project.simple()))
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
            r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'Ops', $3, NOW(), NOW(), 1)"#,
        )
        .bind(team)
        .bind(project)
        .bind(format!("t-{}", team.simple()))
        .execute(&pool)
        .await?;
        for uid in [typed_user, signed_user] {
            sqlx::query(
                r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt", "version")
                   VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
            )
            .bind(Uuid::new_v4())
            .bind(project)
            .bind(team)
            .bind(uid)
            .execute(&pool)
            .await?;
        }
        sqlx::query(
            r#"INSERT INTO "WorkspaceProjectAuthToken" (
                   "_id", "projectId", "workspaceType", "workspaceProjectId", "authToken", "miscData",
                   "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, 'Slack', 'T_CM', 'xoxb-cm', '{}'::jsonb, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .execute(&pool)
        .await?;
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

        let slack = ChatWorkspace::Slack("T_CM");
        assert_eq!(
            connected_account(&pool, slack, project, "U_TYPED")
                .await
                .map_err(|err| format!("{err:?}"))?,
            None
        );
        assert_eq!(
            connected_account(&pool, slack, project, "U_SIGNED")
                .await
                .map_err(|err| format!("{err:?}"))?,
            Some(signed_user)
        );
        let typed_memberships = memberships(&pool, None, slack, &[project], "U_TYPED")
            .await
            .map_err(|err| format!("{err:?}"))?;
        assert!(typed_memberships.members.is_empty());
        assert!(typed_memberships.refused.is_empty());

        let signed_memberships = memberships(&pool, None, slack, &[project], "U_SIGNED")
            .await
            .map_err(|err| format!("{err:?}"))?;
        assert_eq!(signed_memberships.members.len(), 1);
        assert_eq!(signed_memberships.members[0].user_id, signed_user);
        Ok(())
    }
}
