//! OneUptime AI, or its fixing of new incidents or alerts, is turned off in a project: the pages
//! it holds there go to people at once, and their records' feeds say why
//! (`ProjectService.onUpdateSuccess`). Turned on, it changes nothing: it holds the pages of new
//! records only.

use super::records::run_feed;
use super::IncidentsHookDeps;
use crate::policy_runs::ai_holds::{
    release_ai_holds_now, start_released_runs, AiHeldRecordKind, HeldPages,
};
use crate::policy_runs::run_starter::RunStarterRelay;
use async_trait::async_trait;
use chrono::Utc;
use ou_cache::CacheBackend;
use ou_db_pg::{
    DbError, HookContext, HookRegistryError, ModelHooks, OnUpdate, PgHookRegistry, PgRow,
};
use ou_model_hooks::column_value::to_stored_boolean;
use ou_model_hooks::record_entries::RecordFeeds;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// Registers the hooks. Without a database of their own there is nothing for them to do.
pub(super) fn register(
    registry: &mut PgHookRegistry,
    deps: &IncidentsHookDeps,
) -> Result<(), HookRegistryError> {
    let Some(pool) = &deps.postgres else {
        return Ok(());
    };
    registry.register_additional(
        "Project",
        Arc::new(AiSwitchHooks {
            pool: pool.clone(),
            feeds: deps.feeds(),
            cache: deps.cache.clone(),
            run_starter: deps.run_starter.clone(),
        }),
    )
}

/// The held pages that go out as a project is changed by `data`, and why.
fn let_go_by(data: &PgRow) -> Vec<(HeldPages, String)> {
    let is_turned_off = |switch: &str| to_stored_boolean(data.get(switch)) == Some(false);
    if is_turned_off("enableAi") {
        let reason = "OneUptime AI was turned off for this project.";
        return vec![(HeldPages::All, reason.to_string())];
    }
    [
        (
            "enableAutomaticIncidentRemediation",
            AiHeldRecordKind::Incident,
        ),
        ("enableAutomaticAlertRemediation", AiHeldRecordKind::Alert),
    ]
    .into_iter()
    .filter(|(switch, _)| is_turned_off(switch))
    .map(|(_, kind)| {
        let reason = format!("Fixing new {}s automatically was turned off.", kind.noun());
        (HeldPages::OfKind(kind), reason)
    })
    .collect()
}

/// `Project`'s hook for the pages OneUptime AI holds.
struct AiSwitchHooks {
    pool: PgPool,
    feeds: RecordFeeds,
    cache: Option<Arc<dyn CacheBackend>>,
    run_starter: RunStarterRelay,
}

#[async_trait]
impl ModelHooks for AiSwitchHooks {
    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        for (pages, reason) in let_go_by(&on_update.update_by.data) {
            for &project_id in updated_ids {
                let released =
                    release_ai_holds_now(&self.pool, project_id, pages, &reason, Utc::now()).await;
                match released {
                    Ok(run_ids) => {
                        let feed = run_feed(&self.pool, ctx, &self.feeds, self.cache.as_deref());
                        start_released_runs(feed, &self.run_starter, run_ids).await;
                    }
                    // The project is saved: what holds a page until its time is no failure of that.
                    Err(error) => tracing::error!(
                        %project_id,
                        %error,
                        "Could not let go of the pages OneUptime AI holds in the project"
                    ),
                }
            }
        }
        Ok(())
    }
}
