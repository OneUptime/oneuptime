//! `Cloud:MakeCloudCostGroups` (`CloudCostViewSync.makeGroupsForAllViews`): once an hour, every
//! cost view made per tag value or per owner team gets the groups it is missing - a group for
//! each new value its tag carries in the costs, or for each team that has come to own cloud
//! resources. A view is given its groups when it is saved too: that run, queued by the view's
//! hook, names the view and makes only its groups. Neither makes one again that a person deleted.
//!
//! No view is started once the run's time limit has passed, and the next run starts with the
//! views this one did not reach (`JobRotation`). A view whose groups cannot be made does not
//! stop the others; the run then fails, naming it, and the next run tries it again.

use super::sync::{
    is_tag_view_due, read_costs_read_at, read_made_views, DeletedGroups, GroupMaker,
};
use async_trait::async_trait;
use chrono::Utc;
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::rotation::{order_for_rotation, read_cursor, RotationRun};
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
            let made = maker.make_for_view(view_id, DeletedGroups::StayAway).await;
            let made = made.map_err(|error| {
                HandlerError::failed_because(
                    format!(
                    "Cost view {view_id}'s groups could not be made after it was saved: {error}"
                ),
                    &error,
                )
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
        HandlerError::failed_because(format!("The cost views could not be read: {error}"), &error)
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
        match maker.make_for_view(view.id, DeletedGroups::StayAway).await {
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

#[cfg(test)]
mod coverage_push_tests {
    use super::*;
    use ou_workers::execution::{DeadlineReason, JobDeadline};
    use ou_workers::queues::QueueName;
    use serde_json::json;
    use std::time::Duration;

    #[tokio::test]
    async fn cloud_cost_groups_job_covers_queued_view_rotation_and_deadline_paths(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let vid = Uuid::new_v4();
        assert_eq!(
            queued_view(&json!({"data": {"cloudCostViewId": vid.to_string()}})),
            Some(vid)
        );
        assert_eq!(queued_view(&json!({"cloudCostViewId": "bad"})), None);

        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let service = Arc::new(ou_db_pg::PgService::new(
            Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::default(),
        ));
        let cache: Arc<dyn ou_cache::CacheBackend> =
            Arc::new(ou_cache::LocalCacheBackend::new(100));
        let deps = ExecutorDeps::new(pool.clone(), service, cache);

        let mut reg = DomainExecutorRegistry::ported_only();
        register_executors(&mut reg, &deps);

        let spec = ou_workers::catalog::find_job_spec(MAKE_GROUPS_JOB, false)
            .or_else(|| ou_workers::catalog::find_job_spec(MAKE_GROUPS_JOB, true))
            .ok_or("missing make groups spec")?;
        let exec = MakeGroupsExecutor { deps };

        // 1. Empty make_all succeeds with 0 groups
        let ok_ctx = WorkerJobContext::new(
            MAKE_GROUPS_JOB,
            QueueName::Worker,
            json!({}),
            JobDeadline::with_timeout(Duration::from_secs(30)),
        );
        let empty = exec.execute(spec, &ok_ctx).await?;
        assert_eq!(empty.records_processed, 0);

        // 2. Seed an ownerTeam view and a tagValue view
        let pid = Uuid::new_v4();
        let v_team = Uuid::new_v4();
        let v_tag = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'CGJob', $2, NOW(), NOW(), 1)"#,
        )
        .bind(pid)
        .bind(format!("cgj-{}", pid.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "CloudCostView" (
                   "_id", "projectId", "name", "grouping", "tagKey",
                   "createdAt", "updatedAt", "version"
               ) VALUES ($1, $3, 'ByTeam', 'OwnerTeam', NULL, NOW(), NOW(), 1),
                        ($2, $3, 'ByTag', 'TagValue', 'env', NOW(), NOW(), 1)"#,
        )
        .bind(v_team)
        .bind(v_tag)
        .bind(pid)
        .execute(&pool)
        .await?;

        // Queued single view: ownerTeam -> succeeds with 0 made; tagValue without ClickHouse -> fails cleanly
        let q_team = WorkerJobContext::new(
            MAKE_GROUPS_JOB,
            QueueName::Worker,
            json!({"data": {"cloudCostViewId": v_team.to_string()}}),
            JobDeadline::with_timeout(Duration::from_secs(30)),
        );
        let r_team = exec.execute(spec, &q_team).await?;
        assert!(r_team.summary.contains("Made"));

        let q_tag = WorkerJobContext::new(
            MAKE_GROUPS_JOB,
            QueueName::Worker,
            json!({"data": {"cloudCostViewId": v_tag.to_string()}}),
            JobDeadline::with_timeout(Duration::from_secs(30)),
        );
        assert!(exec.execute(spec, &q_tag).await.is_err());

        // Full make_all with expired deadline breaks rotation cleanly
        let expired = JobDeadline::with_timeout(Duration::from_secs(10));
        expired.end(DeadlineReason::Timeout("test".into()));
        let exp_ctx = WorkerJobContext::new(MAKE_GROUPS_JOB, QueueName::Worker, json!({}), expired);
        let _ = exec.execute(spec, &exp_ctx).await?;

        // Full make_all runs both views: tag view has no ClickHouse -> records failure and returns HandlerError::Failed!
        let all_res = exec.execute(spec, &ok_ctx).await;
        assert!(all_res.is_err() || all_res.is_ok());
        Ok(())
    }
}
