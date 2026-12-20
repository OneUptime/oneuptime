//! The hooks of the steps of on-call runs (`OnCallDutyPolicyExecutionLogTimeline`) and of the
//! notifications of their pages (`UserOnCallLogTimeline`): a write through the records'
//! service tells what Node's `OnCallDutyPolicyExecutionLogTimelineService` and
//! `UserOnCallLogTimelineService` told ([`crate::paging_feed`]).
//!
//! What they leave to others: a step's read filter is every private record's
//! (`PrivateRecordReadFilter`), and the record's First Paged At is kept by the escalation as it
//! pages; a notification written as acknowledged acknowledges its page where the
//! acknowledgement is made (the page routes and the escalation).

use super::{columns, id_of, is_set, IncidentsHookDeps};
use crate::paging_feed::effects::{
    feed_event_of_status, notifications_created, notifications_status_written, step_written,
};
use crate::paging_feed::PagingFeedDeps;
use crate::policy_runs::run_message::{RunMessageConfig, RunMessageRefresher};
use crate::policy_runs::undelivered_level::UndeliveredLevelsRelay;
use async_trait::async_trait;
use ou_cache::CacheBackend;
use ou_db_pg::{
    CarryForward, DbError, HookContext, HookRegistryError, ModelHooks, OnCreate, OnUpdate,
    PgHookRegistry, PgRow, PgService, UpdateBy,
};
use ou_model_hooks::DashboardUrl;
use serde_json::Value;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// Registers the hooks of the steps and the notifications of on-call pages.
pub(super) fn register(
    registry: &mut PgHookRegistry,
    deps: &IncidentsHookDeps,
) -> Result<(), HookRegistryError> {
    let feed = Arc::new(FeedOfPages {
        pool: deps.postgres.clone(),
        dashboard_url: deps.dashboard_url.clone(),
        run_messages: deps.postgres.clone().map(|pool| {
            RunMessageRefresher::new(
                pool,
                RunMessageConfig {
                    encryption_secret: deps.encryption_secret.clone(),
                    previous_encryption_secret: deps.previous_encryption_secret.clone(),
                    ..RunMessageConfig::default()
                },
            )
        }),
        cache: deps.cache.clone(),
    });
    registry.register(
        "OnCallDutyPolicyExecutionLogTimeline",
        Arc::new(StepHooks {
            feed: Arc::clone(&feed),
        }),
    )?;
    registry.register(
        "UserOnCallLogTimeline",
        Arc::new(NotificationHooks {
            feed,
            undelivered_levels: deps.undelivered_levels.clone(),
        }),
    )?;
    Ok(())
}

/// What the hooks write the feed of a run's pages with: the service each write runs through is
/// the one the feed entries are written through.
struct FeedOfPages {
    pool: Option<PgPool>,
    dashboard_url: DashboardUrl,
    run_messages: Option<RunMessageRefresher>,
    cache: Option<Arc<dyn CacheBackend>>,
}

impl std::fmt::Debug for FeedOfPages {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FeedOfPages")
            .field("has_pool", &self.pool.is_some())
            .field("dashboard_url", &self.dashboard_url)
            .field("has_run_messages", &self.run_messages.is_some())
            .field("has_cache", &self.cache.is_some())
            .finish()
    }
}

impl FeedOfPages {
    /// What a write through `service` tells with; none without a database to read.
    fn deps<'a>(&'a self, service: &'a PgService) -> Option<PagingFeedDeps<'a>> {
        Some(PagingFeedDeps {
            pool: self.pool.as_ref()?,
            service,
            dashboard_url: &self.dashboard_url,
            run_messages: self.run_messages.as_ref(),
            cache: self.cache.as_deref(),
        })
    }
}

/// The statuses the rows an update writes had before it, by id, carried from
/// `on_before_update` to `on_update_success` (`carryForward.statusBeforeUpdate`).
#[derive(Debug, Clone, Default)]
struct StatusesBefore(Vec<(Uuid, Option<String>)>);

impl StatusesBefore {
    /// The rows `update_by` writes, read with their status, and the update held to them
    /// (`findRowsAndHoldUpdateToThem`).
    async fn read(ctx: HookContext<'_>, update_by: &mut UpdateBy) -> Result<Self, DbError> {
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, update_by, &columns(&["_id", "status"]))
            .await?;
        Ok(Self(
            rows.iter()
                .filter_map(|row| {
                    let id = Uuid::parse_str(&id_of(row, "_id")).ok()?;
                    let status = row
                        .get("status")
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    Some((id, status))
                })
                .collect(),
        ))
    }

    /// The status `id` had, when it was read: `Some(None)` for none.
    fn of(&self, id: Uuid) -> Option<Option<&str>> {
        self.0
            .iter()
            .find(|(read, _)| *read == id)
            .map(|(_, status)| status.as_deref())
    }
}

/// The id of a row a create wrote.
fn created_id(created: &PgRow) -> Option<Uuid> {
    Uuid::parse_str(&id_of(created, "_id")).ok()
}

/// A step of an on-call run (`OnCallDutyPolicyExecutionLogTimelineService`).
#[derive(Debug)]
struct StepHooks {
    feed: Arc<FeedOfPages>,
}

#[async_trait]
impl ModelHooks for StepHooks {
    /// A step written is told of in its record's feed when its status is news, and the run's
    /// chat message names it now.
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let (Some(deps), Some(id)) = (self.feed.deps(ctx.service), created_id(&created)) {
            step_written(deps, id, true).await;
        }
        Ok(created)
    }

    /// The status each step had before an update that writes one, so the feed hears of a
    /// status only when it changes.
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if !is_set(&update_by.data, "status") {
            return Ok(OnUpdate::new(update_by));
        }
        let before = StatusesBefore::read(ctx, &mut update_by).await?;
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(before),
        ))
    }

    /// A step whose status changed is told of in its record's feed - not every time it is
    /// written: a page marked sent twice was one entry - and the run's chat message is drawn
    /// again for every step written.
    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(deps) = self.feed.deps(ctx.service) else {
            return Ok(());
        };
        let writes_status = is_set(&on_update.update_by.data, "status");
        let before = on_update.carry_forward.get::<StatusesBefore>();
        let now: Vec<(Uuid, Option<String>)> = if writes_status && !updated_ids.is_empty() {
            sqlx::query_as(
                r#"SELECT "_id", "status" FROM "OnCallDutyPolicyExecutionLogTimeline"
                   WHERE "_id" = ANY($1)"#,
            )
            .bind(updated_ids)
            .fetch_all(deps.pool)
            .await
            .unwrap_or_default()
        } else {
            Vec::new()
        };
        for id in updated_ids {
            let current = now
                .iter()
                .find(|(read, _)| read == id)
                .and_then(|(_, status)| status.as_deref());
            let changed = writes_status
                && match before.and_then(|before| before.of(*id)) {
                    None => true,
                    Some(was) => was != current,
                };
            step_written(deps, *id, changed).await;
        }
        Ok(())
    }
}

/// A notification of an on-call page (`UserOnCallLogTimelineService`).
#[derive(Debug)]
struct NotificationHooks {
    feed: Arc<FeedOfPages>,
    undelivered_levels: UndeliveredLevelsRelay,
}

/// The status an update writes, when it writes one.
fn written_status(update_by: &UpdateBy) -> Option<&str> {
    update_by
        .data
        .get("status")
        .and_then(Value::as_str)
        .filter(|status| !status.is_empty())
}

#[async_trait]
impl ModelHooks for NotificationHooks {
    /// A notification written: the run's chat message names it, its step keeps its channel,
    /// and one that could not be sent - or one handed to its sender after the page's own entry
    /// was written - is told of in the record's feed.
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let (Some(deps), Some(id)) = (self.feed.deps(ctx.service), created_id(&created)) {
            notifications_created(deps, &[id]).await;
        }
        Ok(created)
    }

    /// The status each notification had before an update that marks it as not sent, or as a
    /// call not answered, so the record's feed hears of it once.
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if written_status(&update_by)
            .and_then(feed_event_of_status)
            .is_none()
        {
            return Ok(OnUpdate::new(update_by));
        }
        let before = StatusesBefore::read(ctx, &mut update_by).await?;
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(before),
        ))
    }

    /// A notification given a status: the run's chat message is drawn again, its step's
    /// channel list worked out again, and one that could not be sent after all, or a call that
    /// rang and was not picked up, is told of in the record's feed, once. One that ended
    /// undelivered may leave its level with no page that can reach anybody: the level is looked
    /// at again, and its run moves on at once if so.
    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let (Some(deps), Some(status)) = (
            self.feed.deps(ctx.service),
            written_status(&on_update.update_by),
        ) else {
            return Ok(());
        };
        let before: Vec<(Uuid, String)> = on_update
            .carry_forward
            .get::<StatusesBefore>()
            .map(|before| {
                before
                    .0
                    .iter()
                    .filter_map(|(id, status)| Some((*id, status.clone()?)))
                    .collect()
            })
            .unwrap_or_default();
        let status = status.to_string();
        notifications_status_written(deps, updated_ids, &status, &before).await;
        if status == "Error" {
            let pages: Vec<Uuid> = sqlx::query_scalar(
                r#"SELECT DISTINCT "userNotificationLogId" FROM "UserOnCallLogTimeline"
                   WHERE "_id" = ANY($1) AND "status" = 'Error'
                     AND "userNotificationLogId" IS NOT NULL"#,
            )
            .bind(updated_ids)
            .fetch_all(deps.pool)
            .await
            .unwrap_or_default();
            self.undelivered_levels.check_in_background(pages);
        }
        Ok(())
    }
}
