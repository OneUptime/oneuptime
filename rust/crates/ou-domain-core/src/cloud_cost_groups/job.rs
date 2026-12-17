//! `Cloud:MakeCloudCostGroups` (`CloudCostViewSync.makeGroupsForAllViews`): once an hour, every
//! cost view made per tag value or per owner team gets the groups it is missing - a group for
//! each new value its tag carries in the costs, or for each team that has come to own cloud
//! resources. A view is given its groups when it is saved too: that run, queued by the view's
//! hook, names the view and makes only its groups.
//!
//! No view is started once the run's time limit has passed, and the next run starts with the
//! views this one did not reach (`JobRotation`). A view whose groups cannot be made does not
//! stop the others; the run then fails, naming it, and the next run tries it again.

use super::sync::{is_tag_view_due, read_costs_read_at, read_made_views, GroupMaker};
use crate::cloud_budgets::rotation::{order_for_rotation, read_cursor, RotationRun};
use async_trait::async_trait;
use chrono::Utc;
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::ExecutorDeps;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::Arc;
use uuid::Uuid;

/// The job's name in the catalog.
pub const MAKE_GROUPS_JOB: &str = "Cloud:MakeCloudCostGroups";

#[derive(Debug)]
struct MakeGroupsExecutor {
    deps: ExecutorDeps,
}

/// The view a queued run names (`makeGroupsSoon`): `data.cloudCostViewId`.
fn queued_view(payload: &Value) -> Option<Uuid> {
    let data = payload.get("data").unwrap_or(payload);
    data.get("cloudCostViewId")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id.trim()).ok())
}

#[async_trait]
impl DomainJobExecutor for MakeGroupsExecutor {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let mut maker = GroupMaker::new(
            self.deps.service.as_ref(),
            &self.deps.pool,
            self.deps.clickhouse.as_ref(),
            Utc::now(),
        );
        if let Some(view_id) = queued_view(&ctx.payload) {
            let made = maker.make_for_view(view_id).await.map_err(|error| {
                HandlerError::Failed(format!(
                    "Cost view {view_id}'s groups could not be made after it was saved: {error}"
                ))
            })?;
            return Ok(JobExecutionResult {
                records_processed: made as u64,
                summary: format!("Made {made} group(s) for cost view {view_id}."),
            });
        }
        make_all(&self.deps, &mut maker, ctx).await
    }
}

async fn make_all(
    deps: &ExecutorDeps,
    maker: &mut GroupMaker<'_>,
    ctx: &WorkerJobContext,
) -> Result<JobExecutionResult, HandlerError> {
    let views = read_made_views(&deps.pool).await.map_err(|error| {
        HandlerError::Failed(format!("The cost views could not be read: {error}"))
    })?;
    let projects: Vec<Uuid> = views
        .iter()
        .filter(|view| view.is_per_tag_value)
        .map(|view| view.project_id)
        .collect();
    let costs_read_at = match read_costs_read_at(&deps.pool, &projects).await {
        Ok(read_at) => Some(read_at),
        // Not knowing when the costs were read, every view reads its values.
        Err(error) => {
            tracing::error!(
                "When the projects' costs were read could not be read; every cost view per tag value reads its values: {error}"
            );
            None
        }
    };
    let cursor = if views.is_empty() {
        None
    } else {
        read_cursor(deps.cache.as_ref(), MAKE_GROUPS_JOB).await
    };
    let count = views.len();
    let views = order_for_rotation(views, |view| Some(view.id.to_string()), cursor.as_deref());
    let mut rotation = RotationRun::new(deps.cache.as_ref(), MAKE_GROUPS_JOB);
    let mut made = 0;
    let mut failed: BTreeMap<Uuid, String> = BTreeMap::new();
    for (key, view) in &views {
        // A view with nothing to do is passed over before the run's place is kept.
        let is_due = !view.is_per_tag_value
            || costs_read_at.as_ref().is_none_or(|read_at| {
                is_tag_view_due(
                    view.groups_made_at,
                    view.last_modified_at,
                    read_at.get(&view.project_id).copied(),
                )
            });
        if !is_due {
            continue;
        }
        if !rotation.begin(key, &ctx.deadline).await {
            break;
        }
        match maker.make_for_view(view.id).await {
            Ok(groups) => made += groups,
            Err(error) => {
                tracing::error!("Cost view {}'s groups could not be made: {error}", view.id);
                failed.insert(view.id, error.to_string());
            }
        }
    }
    rotation.finish(count);
    if failed.is_empty() {
        return Ok(JobExecutionResult {
            records_processed: made as u64,
            summary: format!("Made {made} cost group(s) for {count} view(s)."),
        });
    }
    let failures: Vec<String> = failed
        .iter()
        .map(|(view, error)| format!("{view}: {error}"))
        .collect();
    Err(HandlerError::Failed(format!(
        "Made {made} cost group(s); {} view(s) could not be given all of theirs. {}",
        failed.len(),
        failures.join(" ")
    )))
}

/// Puts `Cloud:MakeCloudCostGroups` on the worker's executors.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    registry.register_job(
        MAKE_GROUPS_JOB,
        Arc::new(MakeGroupsExecutor { deps: deps.clone() }),
    );
}
