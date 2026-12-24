//! What adding or removing one of a monitor's owners does (Node's `MonitorOwnerUserService` and
//! `MonitorOwnerTeamService`, #14522): an entry in the monitor's feed, crediting whoever did it -
//! "👨🏻‍💻 Added **Ada** to the [Monitor API](…) as the owner." in gray when a person is added,
//! "👨🏻‍👩🏻‍👦🏻 Removed team **SRE** from the [Monitor API](…) as the owner." in red when a team
//! is removed - posted to the monitor's Slack and Microsoft Teams channels too, opening with who
//! did it (`sendWorkspaceNotification`, `leadWithAuthor`); and a new owner, or the members of a
//! new owning team, invited to the monitor's channels whose rules invite its owners
//! (`inviteUsersBasedOnRulesAndWorkspaceChannels`, `inviteTeamsBasedOnRulesAndWorkspaceChannels`).
//!
//! The words differ from the other resources' ([`crate::owner_feeds`]), as Node's did. A person
//! is named as every feed entry names them ([`user_markdown`]), a team by its name; a team with
//! none is not written about, nor is a person removed whom the feed cannot name. A monitor that
//! is gone fails the write, as Node's `MonitorService.getMonitorName` did ("Monitor not
//! found.").
//!
//! The post goes out once the entry is written, before the write answers, as Node's
//! `createMonitorFeedItem` awaited it; the invitation goes on in the background, as Node did not
//! wait for it. Neither ever fails the write: the workspace engine logs what it cannot do.

use crate::feed::{
    create_feed_item, find_by_id, team_name, text_of, user_markdown, FeedItem, FeedTable, GRAY_500,
    RED_500,
};
use crate::owner_feeds::{
    actor_of, id_of, owners_to_remove, OwnerKind, OwnersToRemove, OWNER_TEAM_EMOJI,
    OWNER_USER_EMOJI,
};
use crate::{DashboardUrl, ModelHookDeps};
use async_trait::async_trait;
use ou_db_pg::workspace_messaging::{
    WorkspaceEventType, WorkspaceInviteReason, WorkspaceMessage, WorkspaceMessaging,
    WorkspaceMessagingRelay, WorkspaceRecord,
};
use ou_db_pg::{
    DbError, DeleteBy, HookContext, HookRegistryError, ModelHooks, OnCreate, OnDelete,
    PgHookRegistry, PgRow, PgService,
};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use std::sync::Arc;
use uuid::Uuid;

/// A monitor's feed (`MonitorFeed`).
pub const MONITOR_FEED: FeedTable = FeedTable {
    table: "MonitorFeed",
    record_column: "monitorId",
    event_type_column: "monitorFeedEventType",
};

/// `ExceptionMessages.MonitorNotFound`: what a write about a monitor that is gone answers.
pub const MONITOR_NOT_FOUND: &str = "Monitor not found.";

/// The column a monitor's owner row names the monitor by.
const MONITOR_COLUMN: &str = "monitorId";

/// The tables of a monitor's owners: its people, then its teams.
pub const MONITOR_OWNER_TABLES: [&str; 2] = ["MonitorOwnerUser", "MonitorOwnerTeam"];

/// The table of a monitor's owners of `kind`.
pub const fn monitor_owner_table(kind: OwnerKind) -> &'static str {
    match kind {
        OwnerKind::User => MONITOR_OWNER_TABLES[0],
        OwnerKind::Team => MONITOR_OWNER_TABLES[1],
    }
}

/// Registers the hooks of [`MONITOR_OWNER_TABLES`], as each table's own.
pub fn register_monitor_owner_hooks(
    registry: &mut PgHookRegistry,
    deps: &ModelHookDeps,
) -> Result<(), HookRegistryError> {
    for kind in OwnerKind::ALL {
        registry.register(
            monitor_owner_table(kind),
            Arc::new(MonitorOwnerHooks {
                kind,
                dashboard_url: deps.dashboard_url.clone(),
                workspace_messaging: deps.workspace_messaging.clone(),
            }),
        )?;
    }
    Ok(())
}

/// `MonitorService.getMonitorName`: the monitor's name, read as OneUptime, empty for one with
/// none; [`MONITOR_NOT_FOUND`] for a monitor that is gone.
pub async fn monitor_name(service: &PgService, monitor_id: &str) -> Result<String, DbError> {
    match find_by_id(service, "Monitor", monitor_id, &["name"]).await? {
        Some(monitor) => Ok(text_of(&monitor, "name").unwrap_or_default().to_string()),
        None => Err(DbError::BadData(MONITOR_NOT_FOUND.to_string())),
    }
}

/// `MonitorService.getMonitorLinkInDashboard`: the monitor's page.
pub fn monitor_link(dashboard_url: &DashboardUrl, project_id: &str, monitor_id: &str) -> String {
    dashboard_url.add_route(&format!("/{project_id}/monitors/{monitor_id}"))
}

/// The entry saying `owner` (of `kind`) was added to (`removed` false) or removed from
/// (`removed` true) the monitor `monitor_name` whose page is `link`.
pub fn monitor_owner_entry(
    kind: OwnerKind,
    removed: bool,
    owner: MarkdownArg<'_>,
    monitor_name: &str,
    link: &str,
) -> MarkdownText {
    let (verb, preposition) = if removed {
        ("Removed", "from")
    } else {
        ("Added", "to")
    };
    let opening = match kind {
        OwnerKind::User => format!("{OWNER_USER_EMOJI} {verb} **"),
        OwnerKind::Team => format!("{OWNER_TEAM_EMOJI} {verb} team **"),
    };
    let after_owner = format!("** {preposition} the [Monitor ");
    FeedMarkdown::template(
        &[
            opening.as_str(),
            after_owner.as_str(),
            "](",
            ") as the owner.",
        ],
        &[
            owner,
            MarkdownArg::Text(monitor_name),
            MarkdownArg::Text(link),
        ],
    )
}

/// The hooks of one of [`MONITOR_OWNER_TABLES`].
#[derive(Debug)]
struct MonitorOwnerHooks {
    kind: OwnerKind,
    dashboard_url: DashboardUrl,
    workspace_messaging: WorkspaceMessagingRelay,
}

impl MonitorOwnerHooks {
    /// The entry about the owner `owner_id` of the monitor `monitor_id`, added (`removed`
    /// false) or removed (`removed` true); none when there is nobody to name. The reads are
    /// Node's, in Node's order: a read that fails, or a monitor that is gone, fails the caller.
    async fn entry(
        &self,
        service: &PgService,
        project_id: &str,
        monitor_id: &str,
        owner_id: &str,
        removed: bool,
    ) -> Result<Option<MarkdownText>, DbError> {
        let link = monitor_link(&self.dashboard_url, project_id, monitor_id);
        match (self.kind, removed) {
            (OwnerKind::User, false) => {
                let name = monitor_name(service, monitor_id).await?;
                let owner =
                    user_markdown(service, &self.dashboard_url, owner_id, Some(project_id)).await?;
                Ok(Some(monitor_owner_entry(
                    self.kind,
                    removed,
                    MarkdownArg::Markdown(&owner),
                    &name,
                    &link,
                )))
            }
            (OwnerKind::User, true) => {
                let owner =
                    user_markdown(service, &self.dashboard_url, owner_id, Some(project_id)).await?;
                let name = monitor_name(service, monitor_id).await?;
                Ok((!owner.is_empty()).then(|| {
                    monitor_owner_entry(
                        self.kind,
                        removed,
                        MarkdownArg::Markdown(&owner),
                        &name,
                        &link,
                    )
                }))
            }
            (OwnerKind::Team, false) => {
                let Some(team) = team_name(service, owner_id).await? else {
                    return Ok(None);
                };
                let name = monitor_name(service, monitor_id).await?;
                Ok(Some(monitor_owner_entry(
                    self.kind,
                    removed,
                    MarkdownArg::Text(&team),
                    &name,
                    &link,
                )))
            }
            (OwnerKind::Team, true) => {
                let team = team_name(service, owner_id).await?;
                let name = monitor_name(service, monitor_id).await?;
                Ok(team.map(|team| {
                    monitor_owner_entry(self.kind, removed, MarkdownArg::Text(&team), &name, &link)
                }))
            }
        }
    }

    /// Writes `entry` into the monitor's feed, crediting `user_id`, and once it is written posts
    /// it to the monitor's channels, opening with them (`createMonitorFeedItem` with
    /// `sendWorkspaceNotification` and `leadWithAuthor`).
    async fn write(
        &self,
        service: &PgService,
        project_id: &str,
        monitor_id: &str,
        removed: bool,
        entry: MarkdownText,
        user_id: Option<String>,
    ) {
        let (event_type, color) = if removed {
            (self.kind.removed_event_type(), RED_500)
        } else {
            (self.kind.added_event_type(), GRAY_500)
        };
        let markdown = entry.into_string();
        let item = FeedItem {
            record_id: monitor_id.to_string(),
            project_id: project_id.to_string(),
            event_type: event_type.to_string(),
            feed_info_in_markdown: markdown.clone(),
            display_color: Some(color.to_string()),
            user_id: user_id.clone(),
            ..FeedItem::default()
        };
        if create_feed_item(service, MONITOR_FEED, item)
            .await
            .is_none()
        {
            return;
        }
        let record = WorkspaceRecord::new(project_id, WorkspaceEventType::Monitor, monitor_id);
        let mut message = WorkspaceMessage::new(record, markdown);
        message.author_user_id = user_id.filter(|user_id| !user_id.is_empty());
        self.workspace_messaging.post_message(&message).await;
    }

    /// Invites the new owner `owner_id` - a person, or a team's members - to the monitor's
    /// channels whose rules invite its owners: in the background, where the write runs on a
    /// Tokio runtime, else before the write answers.
    async fn invite(&self, project_id: &str, monitor_id: &str, owner_id: &str) {
        let messaging = self.workspace_messaging.clone();
        let record = WorkspaceRecord::new(project_id, WorkspaceEventType::Monitor, monitor_id);
        let owners = vec![owner_id.to_string()];
        let kind = self.kind;
        let invite = async move {
            match kind {
                OwnerKind::User => {
                    messaging
                        .invite_users(&record, &owners, WorkspaceInviteReason::Owners)
                        .await;
                }
                OwnerKind::Team => messaging.invite_teams(&record, &owners).await,
            }
        };
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => {
                ou_runtime::requests::spawn_on(&runtime, invite);
            }
            Err(_) => invite.await,
        }
    }
}

#[async_trait]
impl ModelHooks for MonitorOwnerHooks {
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let monitor_id = id_of(&created, MONITOR_COLUMN);
        let project_id = id_of(&created, "projectId");
        let owner_id = id_of(&created, self.kind.column());
        if monitor_id.is_empty() || project_id.is_empty() || owner_id.is_empty() {
            return Ok(created);
        }
        let added_by = Some(id_of(&created, "createdByUserId"))
            .filter(|user_id| !user_id.is_empty())
            .or_else(|| actor_of(&on_create.create_by.props));
        if let Some(entry) = self
            .entry(ctx.service, &project_id, &monitor_id, &owner_id, false)
            .await?
        {
            self.write(
                ctx.service,
                &project_id,
                &monitor_id,
                false,
                entry,
                added_by,
            )
            .await;
        }
        self.invite(&project_id, &monitor_id, &owner_id).await;
        Ok(created)
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        owners_to_remove(ctx, delete_by, MONITOR_COLUMN, self.kind).await
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(removed) = on_delete.carry_forward.take::<OwnersToRemove>() else {
            return Ok(());
        };
        let removed_by = actor_of(&on_delete.delete_by.props);
        for row in &removed.rows {
            let monitor_id = id_of(row, MONITOR_COLUMN);
            let project_id = id_of(row, "projectId");
            let owner_id = id_of(row, self.kind.column());
            if monitor_id.is_empty() || project_id.is_empty() || owner_id.is_empty() {
                continue;
            }
            if let Some(entry) = self
                .entry(ctx.service, &project_id, &monitor_id, &owner_id, true)
                .await?
            {
                self.write(
                    ctx.service,
                    &project_id,
                    &monitor_id,
                    true,
                    entry,
                    removed_by.clone(),
                )
                .await;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_entries_are_node_s() {
        let link = "http://localhost/dashboard/p/monitors/m";
        let owner = "[Ada](http://localhost/dashboard/p/users/u)";
        let cases = [
            (
                OwnerKind::User,
                false,
                format!("👨🏻‍💻 Added **{owner}** to the [Monitor API \\[eu\\]]({link}) as the owner."),
            ),
            (
                OwnerKind::User,
                true,
                format!(
                    "👨🏻‍💻 Removed **{owner}** from the [Monitor API \\[eu\\]]({link}) as the owner."
                ),
            ),
        ];
        for (kind, removed, expected) in cases {
            let markdown = FeedMarkdown::template(
                &["[Ada](", ")"],
                &[MarkdownArg::Text("http://localhost/dashboard/p/users/u")],
            );
            assert_eq!(
                monitor_owner_entry(
                    kind,
                    removed,
                    MarkdownArg::Markdown(&markdown),
                    "API [eu]",
                    link
                )
                .as_str(),
                expected
            );
        }
        assert_eq!(
            monitor_owner_entry(
                OwnerKind::Team,
                false,
                MarkdownArg::Text("SRE *core*"),
                "API",
                link
            )
            .as_str(),
            format!("👨🏻‍👩🏻‍👦🏻 Added team **SRE \\*core\\*** to the [Monitor API]({link}) as the owner.")
        );
        assert_eq!(
            monitor_owner_entry(OwnerKind::Team, true, MarkdownArg::Text("SRE"), "API", link)
                .as_str(),
            format!("👨🏻‍👩🏻‍👦🏻 Removed team **SRE** from the [Monitor API]({link}) as the owner.")
        );
    }

    #[test]
    fn a_monitor_s_page_is_its_page_in_the_project() {
        assert_eq!(
            monitor_link(
                &DashboardUrl::new(true, "oneuptime.example.com"),
                "p1",
                "m1"
            ),
            "https://oneuptime.example.com/dashboard/p1/monitors/m1"
        );
    }
}
