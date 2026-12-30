//! How an on-call line names its people and its moments in each workspace the project is
//! connected to, and in a policy's feed (Node's `Utils/OnCall/OnCallChatByWorkspace.ts`).
//!
//! - In a workspace, somebody is named by the account they connected there (`@ana`), else as a
//!   feed names them; someone only invited by the name typed with their invitation; and nobody
//!   by an address.
//! - Slack and Microsoft Teams show a moment in each reader's own zone; Mattermost and Matrix
//!   have no way to, so there it is words, in the zone the shifts are set in.

use crate::policy_runs::chat_text::{MomentText, NotPagedBecause, NotPagedPerson};
use chrono::{DateTime, Utc};
use ou_db_pg::workspace_messaging::{
    WorkspaceEventType, WorkspaceMention, WorkspaceMessage, WorkspaceMessaging, WorkspaceRecord,
    WorkspaceType, WorkspaceUpdateKind,
};
use ou_db_pg::PgService;
use ou_markdown::{lead_with_author, FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::feed::{
    display_name, member_name, pending_invitee_name, text_markdown, user_markdown, user_name_parts,
    FEED_NOBODY_NAMED,
};
use ou_model_hooks::DashboardUrl;
use ou_notifications::{workspace_message_time, workspace_people};
use ou_workers::ExecutorDeps;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// What an on-call policy's feed and channels are written through.
#[derive(Debug, Clone)]
pub struct PolicyChannels {
    /// The records' service: the feed's entries, and the people a line names.
    pub service: Arc<PgService>,
    /// The project's workspaces.
    pub workspaces: Arc<dyn WorkspaceMessaging>,
    /// Where the Dashboard is, for the links a line holds.
    pub dashboard_url: DashboardUrl,
}

impl PolicyChannels {
    /// The channels a job writes to, through the worker's stores.
    pub fn from_executor_deps(deps: &ExecutorDeps) -> Self {
        Self {
            service: Arc::clone(&deps.service),
            workspaces: Arc::clone(&deps.workspace_messaging),
            dashboard_url: DashboardUrl::from_env(&deps.env),
        }
    }

    /// Somebody as a policy's feed names them: a member as a link to their page, someone only
    /// invited as text, and "Somebody" when there is no name to say.
    pub async fn name_in_feed(&self, project_id: Uuid, user_id: Uuid) -> MarkdownText {
        name_in_feed(&self.service, &self.dashboard_url, project_id, user_id).await
    }

    /// Somebody as `workspace`'s channels name them, and how a line mentions them there: by the
    /// account they connected, else as the feed names them, and mentioned only by an account.
    pub async fn person_in(
        &self,
        workspace: WorkspaceType,
        project_id: Uuid,
        user_id: Uuid,
    ) -> (MarkdownText, Option<WorkspaceMention>) {
        let people = ChatPeople {
            service: &self.service,
            workspaces: self.workspaces.as_ref(),
            dashboard_url: &self.dashboard_url,
        };
        people.person_in(workspace, project_id, user_id).await
    }

    /// Somebody a schedule's rotation reaches whom nothing pages: their name as `bold` text -
    /// none when there is none to say - and why.
    pub async fn not_paged(&self, project_id: Uuid, user_id: Uuid) -> NotPagedPerson {
        let (name, because) = self.name_of_not_paged(project_id, user_id).await;
        NotPagedPerson {
            name: if name.is_empty() {
                MarkdownText::default()
            } else {
                FeedMarkdown::template(&["**", "**"], &[MarkdownArg::Text(&name)])
            },
            because,
        }
    }

    /// The name of somebody whom nothing pages - the one typed with their invitation while they are
    /// only invited, and an empty one when there is none to say - and why.
    pub(super) async fn name_of_not_paged(
        &self,
        project_id: Uuid,
        user_id: Uuid,
    ) -> (String, NotPagedBecause) {
        let (project, user) = (project_id.to_string(), user_id.to_string());
        match pending_invitee_name(&self.service, &user, &project).await {
            Ok(Some(invitee)) => (
                display_name(invitee.as_deref()),
                NotPagedBecause::NotJoinedYet,
            ),
            Ok(None) => {
                let name = match user_name_parts(&self.service, &user).await {
                    Ok(Some((name, _))) => display_name(name.as_deref()),
                    _ => String::new(),
                };
                (name, NotPagedBecause::NotAMember)
            }
            Err(error) => {
                tracing::error!(%project_id, %user_id, %error, "Could not read who an on-call hand-off names that nothing pages; they are said to be no member, with no name");
                (String::new(), NotPagedBecause::NotAMember)
            }
        }
    }
}

/// Somebody as a policy's feed names them: a member as a link to their page, someone only invited
/// as text, and "Somebody" when there is no name to say (`OnCallChatByWorkspace.nameIn(null)`).
pub async fn name_in_feed(
    service: &PgService,
    dashboard_url: &DashboardUrl,
    project_id: Uuid,
    user_id: Uuid,
) -> MarkdownText {
    let name = user_markdown(
        service,
        dashboard_url,
        &user_id.to_string(),
        Some(&project_id.to_string()),
    )
    .await;
    match name {
        Ok(name) if !name.is_empty() => name,
        Ok(_) => text_markdown(FEED_NOBODY_NAMED),
        Err(error) => {
            tracing::warn!(%project_id, %user_id, %error, "Could not read the name of somebody an on-call line names");
            text_markdown(FEED_NOBODY_NAMED)
        }
    }
}

/// How the people an on-call line names are read: through the records' service, the project's
/// workspaces, and the Dashboard their pages are on (`OnCallChatByWorkspace`).
#[derive(Clone, Copy, Debug)]
pub struct ChatPeople<'a> {
    /// The records' service.
    pub service: &'a PgService,
    /// The project's workspaces.
    pub workspaces: &'a dyn WorkspaceMessaging,
    /// Where the Dashboard is.
    pub dashboard_url: &'a DashboardUrl,
}

impl ChatPeople<'_> {
    /// Somebody as `workspace`'s channels name them, and how a line mentions them there: by the
    /// account they connected, else as the feed names them, and mentioned only by an account
    /// (`OnCallChatByWorkspace.nameIn`, `mentionIn`).
    pub async fn person_in(
        &self,
        workspace: WorkspaceType,
        project_id: Uuid,
        user_id: Uuid,
    ) -> (MarkdownText, Option<WorkspaceMention>) {
        let (project, user) = (project_id.to_string(), user_id.to_string());
        // Someone only invited is named by their invitation, whatever they connected before.
        let is_invited = pending_invitee_name(self.service, &user, &project)
            .await
            .is_ok_and(|invited| invited.is_some());
        let account = if is_invited {
            None
        } else {
            self.workspaces
                .account_in_workspace(&project, &user, workspace)
                .await
        };
        let in_feed = || name_in_feed(self.service, self.dashboard_url, project_id, user_id);
        let Some(account) = account else {
            return (in_feed().await, None);
        };
        let mentioned_as = match (workspace, &account.connected_as) {
            (WorkspaceType::Mattermost, connected_as) => connected_as.clone().unwrap_or_default(),
            (WorkspaceType::MicrosoftTeams | WorkspaceType::Matrix, Some(name)) => name.clone(),
            _ => match user_name_parts(self.service, &user).await {
                Ok(Some((name, email))) => member_name(name.as_deref(), email.as_deref()),
                _ => String::new(),
            },
        };
        let mention = workspace_people::mention(workspace, &account.id, &mentioned_as);
        let name = match &account.name {
            Some(name) => FeedMarkdown::template(&["@", ""], &[MarkdownArg::Text(name)]),
            None => in_feed().await,
        };
        (name, mention)
    }

    /// A line for each workspace the project is connected to, with its people named as that
    /// workspace knows them (`OnCallChatByWorkspace.write`): `say` is handed the names of
    /// `people`, in their order. A line that comes out empty is left out.
    pub async fn lines_by_workspace(
        &self,
        project_id: Uuid,
        people: &[Uuid],
        say: impl Fn(&[MarkdownText]) -> MarkdownText + Send + Sync,
    ) -> Vec<(WorkspaceType, String)> {
        let mut lines = Vec::new();
        for workspace in self
            .workspaces
            .connected_workspaces(&project_id.to_string())
            .await
        {
            let mut names = Vec::with_capacity(people.len());
            for user_id in people {
                names.push(self.person_in(workspace, project_id, *user_id).await.0);
            }
            let line = say(&names);
            if !line.is_empty() {
                lines.push((workspace, line.into_string()));
            }
        }
        lines
    }
}

/// A line about a policy that names people, for the channels whose rules want it.
#[derive(Debug, Clone, Copy)]
pub struct PolicyLine<'a> {
    /// The project.
    pub project_id: Uuid,
    /// The policy.
    pub policy_id: Uuid,
    /// What the line is, for the rules that choose the updates they post.
    pub kind: WorkspaceUpdateKind,
    /// Whom it names.
    pub people: &'a [Uuid],
    /// Who made the change it says, whose name opens it.
    pub author: Option<Uuid>,
}

impl PolicyChannels {
    /// Posts `line` to its policy's channels, as each workspace reads it
    /// (`OnCallChatByWorkspace.write`): `say` is handed the names of the line's people, in
    /// their order, and how a moment reads there.
    pub async fn post_line(
        &self,
        pool: &PgPool,
        line: PolicyLine<'_>,
        now: DateTime<Utc>,
        say: impl Fn(&[MarkdownText], MomentText<'_>) -> MarkdownText + Send + Sync,
    ) {
        let project = line.project_id.to_string();
        let workspaces = self.workspaces.connected_workspaces(&project).await;
        if workspaces.is_empty() {
            return;
        }
        let zone = policy_timezone(pool, line.policy_id).await;
        let mut written = Vec::with_capacity(workspaces.len() + 1);
        for workspace in std::iter::once(None).chain(workspaces.into_iter().map(Some)) {
            let mut names = Vec::with_capacity(line.people.len() + 1);
            for user_id in line.people.iter().chain(line.author.iter()) {
                names.push(match workspace {
                    Some(workspace) => self.person_in(workspace, line.project_id, *user_id).await.0,
                    None => self.name_in_feed(line.project_id, *user_id).await,
                });
            }
            let (people, author) = names.split_at(line.people.len());
            let says = with_moments_in(workspace, zone.as_deref(), now, |moment| {
                say(people, moment)
            });
            let author = author.first().map(MarkdownText::as_str).unwrap_or_default();
            written.push((workspace, lead_with_author(author, says.as_str())));
        }
        let anywhere = written
            .iter()
            .find(|(workspace, _)| workspace.is_none())
            .map(|(_, says)| says.clone())
            .unwrap_or_default();
        let mut message = WorkspaceMessage::new(
            WorkspaceRecord::new(
                project,
                WorkspaceEventType::OnCallDutyPolicy,
                line.policy_id.to_string(),
            ),
            anywhere,
        );
        message.update_kinds = Some(vec![line.kind]);
        message.markdown_by_workspace_type = written
            .into_iter()
            .filter_map(|(workspace, says)| Some((workspace?, says)))
            .collect();
        self.workspaces.post_message(&message).await;
    }
}

/// The zone the schedules a policy pages set their hand-offs in, when it is one for all of them
/// (`OnCallChatByWorkspace.getPolicyTimezone`).
async fn policy_timezone(pool: &PgPool, policy_id: Uuid) -> Option<String> {
    let zones: Result<Vec<String>, sqlx::Error> = sqlx::query_scalar(
        r#"SELECT DISTINCT COALESCE(NULLIF(s."timezone", ''), 'UTC')
           FROM "OnCallDutyPolicyEscalationRuleSchedule" r
           JOIN "OnCallDutyPolicySchedule" s ON s."_id" = r."onCallDutyPolicyScheduleId"
           WHERE r."onCallDutyPolicyId" = $1 AND r."deletedAt" IS NULL AND s."deletedAt" IS NULL"#,
    )
    .bind(policy_id)
    .fetch_all(pool)
    .await;
    match zones {
        Ok(zones) => match zones.as_slice() {
            [zone] => Some(zone.clone()),
            _ => None,
        },
        Err(error) => {
            tracing::warn!(%policy_id, %error, "Could not read the zone of an on-call policy's schedules");
            None
        }
    }
}

/// How a moment reads in `workspace`'s channels: in each reader's zone where the workspace can
/// show one, else in words, in `zone` (`OnCallChatByWorkspace.momentIn`). With no workspace, as
/// the message's own text says it, for a channel no text was written for.
pub fn with_moments_in<T>(
    workspace: Option<WorkspaceType>,
    zone: Option<&str>,
    now: DateTime<Utc>,
    write: impl FnOnce(MomentText<'_>) -> T,
) -> T {
    match workspace {
        Some(WorkspaceType::Mattermost | WorkspaceType::Matrix) => {
            write(&|at| workspace_message_time::date_and_time_in_zone(at, zone, now))
        }
        Some(WorkspaceType::Slack | WorkspaceType::MicrosoftTeams) | None => {
            write(&workspace_message_time::date_and_time)
        }
    }
}
