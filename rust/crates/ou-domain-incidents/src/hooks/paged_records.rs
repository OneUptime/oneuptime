//! An incident, an alert or an episode that is deleted while on-call policies page about it: the
//! runs go with it, and their messages in the project's chats say so.

use super::{columns, id_of, IncidentsHookDeps};
use crate::policy_runs::execute_pending::PendingRecordKind;
use crate::policy_runs::run_message::{read_last_words, say_last_words, LastWords};
use async_trait::async_trait;
use ou_db_pg::{
    CarryForward, DbError, DeleteBy, HookContext, HookRegistryError, ModelHooks, OnDelete,
    PgHookRegistry,
};
use ou_model_hooks::record_entries::RecordFeeds;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// Registers the hooks. Without a database of their own there is nothing for them to read.
pub(super) fn register(
    registry: &mut PgHookRegistry,
    deps: &IncidentsHookDeps,
) -> Result<(), HookRegistryError> {
    let Some(pool) = &deps.postgres else {
        return Ok(());
    };
    for (table, kind) in [
        ("Incident", PendingRecordKind::Incident),
        ("Alert", PendingRecordKind::Alert),
        ("IncidentEpisode", PendingRecordKind::IncidentEpisode),
        ("AlertEpisode", PendingRecordKind::AlertEpisode),
    ] {
        let hooks = PagedRecordHooks {
            kind,
            pool: pool.clone(),
            feeds: deps.feeds(),
        };
        registry.register_additional(table, Arc::new(hooks))?;
    }
    Ok(())
}

struct PagedRecordHooks {
    kind: PendingRecordKind,
    pool: PgPool,
    feeds: RecordFeeds,
}

#[async_trait]
impl ModelHooks for PagedRecordHooks {
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &columns(&["_id"]))
            .await?;
        let ids = rows.iter().map(|row| Uuid::parse_str(&id_of(row, "_id")));
        let ids: Vec<Uuid> = ids.filter_map(Result::ok).collect();
        let last_words =
            read_last_words(&self.pool, &self.feeds.dashboard_url, self.kind, &ids).await;
        let last_words = last_words.unwrap_or_else(|error| {
            tracing::error!(
                record = self.kind.noun(),
                %error,
                "Could not read which on-call runs page about records that are deleted: their chat messages stay as they are"
            );
            Vec::new()
        });
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(last_words),
        ))
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if let Some(last_words) = on_delete.carry_forward.take::<Vec<LastWords>>() {
            let messaging = Arc::clone(&self.feeds.workspace_messaging);
            say_last_words(messaging, last_words, deleted_ids);
        }
        Ok(())
    }
}
