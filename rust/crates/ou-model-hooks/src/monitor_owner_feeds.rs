//! What adding or removing one of a monitor's owners does (Node's `MonitorOwnerUserService` and
//! `MonitorOwnerTeamService`, #14522): an entry in the monitor's feed, crediting whoever did it -
//! "👨🏻‍💻 Added **Ada** to the [Monitor API](…) as the owner." in gray when a person is added,
//! "👨🏻‍👩🏻‍👦🏻 Removed team **SRE** from the [Monitor API](…) as the owner." in red when a team
//! is removed - posted to the monitor's Slack and Microsoft Teams channels too, opening with who
//! did it (`sendWorkspaceNotification`, `leadWithAuthor`); and a new owner, or the members of a
//! new owning team, invited to the monitor's channels whose rules invite its owners
//! (`inviteUsersBasedOnRulesAndWorkspaceChannels`, `inviteTeamsBasedOnRulesAndWorkspaceChannels`).
//!
//! The words differ from the other resources' ([`crate::owner_feeds`]), as Node's did, and are
//! those of the records that have channels ([`crate::entry_words::owner_changed`]). A person or a
//! team whom the feed cannot name is not written about.
//!
//! The post goes out once the entry is written, before the write answers, as Node's
//! `createMonitorFeedItem` awaited it; the invitation goes on in the background, as Node did not
//! wait for it. Neither ever fails the write: an entry that cannot be written now is written by
//! its job ([`crate::owner_lines`]), and the workspace engine logs what it cannot do.

use crate::feed::FeedTable;
use crate::owner_feeds::OwnerKind;
use crate::owner_lines::{OwnersTable, RemovedOwners};
use crate::record_entries::RecordFeeds;
use crate::ModelHookDeps;
use async_trait::async_trait;
use ou_db_pg::workspace_messaging::WorkspaceEventType;
use ou_db_pg::{
    DbError, DeleteBy, HookContext, HookRegistryError, ModelHooks, OnCreate, OnDelete,
    PgHookRegistry, PgRow,
};
use std::sync::Arc;
use uuid::Uuid;

/// A monitor's feed (`MonitorFeed`).
pub const MONITOR_FEED: FeedTable = FeedTable {
    table: "MonitorFeed",
    record_column: "monitorId",
    event_type_column: "monitorFeedEventType",
};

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
                owners: OwnersTable {
                    record_type: WorkspaceEventType::Monitor.as_str(),
                    record_column: MONITOR_FEED.record_column,
                    kind,
                },
                feeds: deps.record_feeds(),
            }),
        )?;
    }
    Ok(())
}

/// The hooks of one of [`MONITOR_OWNER_TABLES`].
#[derive(Debug)]
struct MonitorOwnerHooks {
    owners: OwnersTable,
    feeds: RecordFeeds,
}

#[async_trait]
impl ModelHooks for MonitorOwnerHooks {
    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        self.owners.keep_line(on_create);
        Ok(())
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        self.owners
            .tell_added(ctx.service, &self.feeds, on_create, &created)
            .await;
        self.owners.invite(&self.feeds, &created).await;
        Ok(created)
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        self.owners.keep_lines_of_removed(ctx, delete_by).await
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if let Some(removed) = on_delete.carry_forward.take::<RemovedOwners>() {
            removed.tell(ctx.service, &self.feeds, deleted_ids).await;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry_words::owner_changed;
    use crate::record_entries::RecordName;
    use crate::DashboardUrl;
    use ou_db_pg::workspace_messaging::WorkspaceRecord;
    use ou_markdown::{FeedMarkdown, MarkdownArg};

    #[test]
    fn the_entries_are_node_s() {
        let link = "http://localhost/dashboard/p/monitors/m";
        let named = |name: &str| RecordName::new("Monitor", name, link).markdown();
        let owner = "[Ada](http://localhost/dashboard/p/users/u)";
        let ada = FeedMarkdown::template(
            &["[Ada](", ")"],
            &[MarkdownArg::Text("http://localhost/dashboard/p/users/u")],
        );
        let cases = [
            (
                false,
                format!("👨🏻‍💻 Added **{owner}** to the [Monitor API \\[eu\\]]({link}) as the owner."),
            ),
            (
                true,
                format!(
                    "👨🏻‍💻 Removed **{owner}** from the [Monitor API \\[eu\\]]({link}) as the owner."
                ),
            ),
        ];
        for (removed, expected) in cases {
            let ada = MarkdownArg::Markdown(&ada);
            let entry = owner_changed(OwnerKind::User, removed, ada, &named("API [eu]"));
            assert_eq!(entry, expected);
        }
        let entry_of = |removed: bool, team: &str| {
            let team = MarkdownArg::Text(team);
            owner_changed(OwnerKind::Team, removed, team, &named("API"))
        };
        assert_eq!(
            entry_of(false, "SRE *core*"),
            format!("👨🏻‍👩🏻‍👦🏻 Added team **SRE \\*core\\*** to the [Monitor API]({link}) as the owner.")
        );
        assert_eq!(
            entry_of(true, "SRE"),
            format!("👨🏻‍👩🏻‍👦🏻 Removed team **SRE** from the [Monitor API]({link}) as the owner.")
        );
    }

    #[test]
    fn a_monitor_s_page_is_its_page_in_the_project() {
        let feeds =
            RecordFeeds::without_channels(&DashboardUrl::new(true, "oneuptime.example.com"));
        assert_eq!(
            feeds.link(&WorkspaceRecord::new(
                "p1",
                WorkspaceEventType::Monitor,
                "m1"
            )),
            "https://oneuptime.example.com/dashboard/p1/monitors/m1"
        );
    }
}
