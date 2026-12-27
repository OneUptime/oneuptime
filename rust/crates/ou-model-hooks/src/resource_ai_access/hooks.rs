//! The hooks of the places OneUptime AI works in that have a table of their own - each kind of
//! resource an AI agent serves, and Kubernetes clusters: what AI may do there is held to
//! [`super::settings`], a change of it is told on the place's feed, and a delete settles what
//! its AI agent had in flight ([`super::cleanup`]). They run beside whatever other hooks the
//! table has.

use super::settings::{Place, Teller};
use super::{binding, cleanup, fix_again, settings, AiResourceType};
use crate::deps::{DashboardUrl, ModelHookDeps};
use crate::feed::{create_feed_item, find_by_id, text_of};
use crate::owner_feeds::{OwnedResource, OWNED_RESOURCES};
use async_trait::async_trait;
use ou_db_pg::{
    CarryForward, CreateBy, DbError, DeleteBy, HookContext, HookRegistryError, ModelHooks,
    OnCreate, OnDelete, OnUpdate, PgHookRegistry, PgRow, PgService, UpdateBy,
};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// When a Runner was first bound to a cluster: an agent that registers later leaves a binding
/// somebody cleared as it is.
const RUNNER_BOUND_AT: &str = "aiAccessRunnerBoundAt";

/// The places whose hooks [`register_resource_ai_access_hooks`] registers, with the table of
/// each: every kind of resource but the cloud accounts, whose hooks are
/// `crate::cloud_account`'s, and Kubernetes clusters.
fn places() -> Vec<(Place, cleanup::Deleted, &'static str)> {
    let resources = AiResourceType::ALL
        .into_iter()
        .filter(|kind| kind.cloud().is_none())
        .map(|kind| {
            (
                Place::Resource(kind),
                cleanup::Deleted::Resources(kind),
                kind.table(),
            )
        });
    resources
        .chain([(
            Place::KubernetesCluster,
            cleanup::Deleted::KubernetesClusters,
            "KubernetesCluster",
        )])
        .collect()
}

/// The tables whose hooks [`register_resource_ai_access_hooks`] registers.
#[cfg(test)]
pub(crate) fn resource_tables() -> Vec<&'static str> {
    places().into_iter().map(|(_, _, table)| table).collect()
}

/// Registers the hooks of every place with a table of its own.
pub fn register_resource_ai_access_hooks(
    registry: &mut PgHookRegistry,
    deps: &ModelHookDeps,
) -> Result<(), HookRegistryError> {
    for (place, deleted, table) in places() {
        let Some(resource) = OWNED_RESOURCES
            .iter()
            .find(|resource| resource.table == table)
        else {
            return Err(HookRegistryError::UnknownTable(table.to_string()));
        };
        registry.register_additional(
            table,
            Arc::new(AiAccessHooks {
                place,
                deleted,
                resource,
                dashboard_url: deps.dashboard_url.clone(),
                postgres: deps.postgres.clone(),
            }),
        )?;
    }
    Ok(())
}

/// The hooks of one kind of place.
#[derive(Debug)]
struct AiAccessHooks {
    place: Place,
    deleted: cleanup::Deleted,
    /// Its table, its feed and its pages.
    resource: &'static OwnedResource,
    dashboard_url: DashboardUrl,
    /// Where what waited for Fixes is queued.
    postgres: Option<PgPool>,
}

impl AiAccessHooks {
    /// What a person's write changed of what AI may do there, a line each.
    async fn changes(
        &self,
        service: &PgService,
        data: &PgRow,
        before: &settings::Settings,
    ) -> Result<Vec<MarkdownText>, DbError> {
        let mut changes = settings::describe_changes(self.place, data, before);
        let writes_runner = settings::RUNNER_KEYS
            .iter()
            .any(|key| data.contains_key(*key));
        if self.place != Place::KubernetesCluster || !writes_runner {
            return Ok(changes);
        }
        let runner = settings::bound_runner(data).map(|id| id.to_ascii_lowercase());
        let was = before.runner_id.as_deref().map(str::to_ascii_lowercase);
        match runner {
            runner if runner == was => {}
            Some(id) => {
                let row = find_by_id(service, "Runner", &id, &["name"]).await?;
                let name = row.as_ref().and_then(|row| text_of(row, "name"));
                changes.push(FeedMarkdown::template(
                    &["Runner **", "** bound to run kubectl"],
                    &[MarkdownArg::Text(name.unwrap_or(&id))],
                ));
            }
            None => changes.push(FeedMarkdown::template(
                &["Runner cleared, so AI runs no kubectl on this cluster"],
                &[],
            )),
        }
        Ok(changes)
    }

    /// Tells a place's feed what a person's write changed of what AI may do there.
    async fn tell(
        &self,
        service: &PgService,
        on_update: &OnUpdate,
        before: &settings::Settings,
        record_id: &str,
    ) -> Result<(), DbError> {
        let data = &on_update.update_by.data;
        let changes = self.changes(service, data, before).await?;
        let (Some(project_id), false) = (before.project_id.as_deref(), changes.is_empty()) else {
            return Ok(());
        };
        let table = self.resource.table;
        let link = self
            .resource
            .link
            .markdown_link(table, service, &self.dashboard_url, project_id, record_id)
            .await?;
        let teller = Teller {
            service,
            dashboard_url: &self.dashboard_url,
            user_id: on_update.update_by.props.user_id.as_deref(),
            project_id,
        };
        let change =
            settings::access_change(self.place, teller, data, before, &changes, &link).await?;
        let item = change.into_feed_item(teller, record_id, format!("{table}Updated"));
        create_feed_item(service, self.resource.feed, item).await;
        Ok(())
    }
}

#[async_trait]
impl ModelHooks for AiAccessHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        settings::check_create(self.place, &mut create_by)?;
        if self.place == Place::KubernetesCluster && !create_by.props.is_root {
            binding::check_create(ctx.service, &create_by).await?;
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if !settings::writes_ai_access(self.place, &update_by.data) {
            return Ok(OnUpdate::new(update_by));
        }
        let write = settings::check_update(ctx, self.place, &mut update_by).await?;
        Ok(match write {
            Some(write) => OnUpdate::with_carry_forward(update_by, CarryForward::new(write)),
            None => OnUpdate::new(update_by),
        })
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        // The server's own writes, too: an AI agent's configuration may turn them on.
        let written = &on_update.update_by.data;
        fix_again::after_settings_were_written(
            self.postgres.as_ref(),
            self.place,
            written,
            updated_ids,
        )
        .await;
        let Some(write) = on_update.carry_forward.get::<settings::AccessWrite>() else {
            return Ok(());
        };
        for id in updated_ids {
            let id = id.to_string();
            let Some(before) = write.before.get(&id) else {
                continue;
            };
            // The write stands: who changed what AI may do is told as far as it can be.
            if let Err(error) = self.tell(ctx.service, on_update, before, &id).await {
                tracing::error!(
                    "Could not record who changed what OneUptime AI may do on {} {id}: {error}",
                    self.resource.table
                );
            }
        }
        settings::mark_configured(ctx, write, updated_ids).await?;
        let binds_a_runner = self.place == Place::KubernetesCluster
            && settings::bound_runner(&on_update.update_by.data).is_some();
        if binds_a_runner {
            let ids = updated_ids.iter().map(Uuid::to_string).collect();
            settings::stamp_once(ctx, ids, RUNNER_BOUND_AT).await?;
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let deleted = cleanup::before_delete(ctx, self.deleted, &mut delete_by).await?;
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(deleted),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if let Some(deleted) = on_delete.carry_forward.get::<cleanup::DeletedResources>() {
            cleanup::after_delete(
                ctx.service,
                deleted,
                deleted_ids,
                &on_delete.delete_by.props,
            )
            .await;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_place_but_a_cloud_account_has_its_hooks_and_its_feed() -> Result<(), HookRegistryError>
    {
        let mut registry = PgHookRegistry::new();
        register_resource_ai_access_hooks(&mut registry, &ModelHookDeps::new())?;
        for kind in AiResourceType::ALL {
            assert_eq!(
                registry.get(kind.table()).is_some(),
                kind.cloud().is_none(),
                "{}",
                kind.table()
            );
        }
        assert!(registry.get("KubernetesCluster").is_some());
        assert!(ou_db_pg::find_table("KubernetesCluster")
            .is_some_and(|table| table.find_column(RUNNER_BOUND_AT).is_some()));
        Ok(())
    }
}
