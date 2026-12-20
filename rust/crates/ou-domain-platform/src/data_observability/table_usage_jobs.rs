//! Runs the jobs that read what a project's spans say of its data (Node's
//! `DataObservability:DiscoverTableUsageForProjects` and `DataObservability:DiscoverTableUsage` of
//! `Workers/Jobs/DataObservability/DataObservabilityJobs.ts` and `SpanDiscovery.ts` at
//! `9d77202ce4e`): every fifteen minutes, one discovery for each project whose databases are read,
//! as its own job — both which services read and write each table (`TableUsageDiscovery`), and
//! which jobs ran from their traces (`TraceJobDiscovery`).
//!
//! The jobs are read whether or not the table usage could be: a read of the table usage that ran
//! out of time never starves trace job discovery (#12348). The table usage's error still fails the
//! job once the jobs are read.

use super::metric_rows::{ClickHouseMetricRowsWriter, MetricCatalog, MetricRowsWriter};
use super::table_usage::{projects_to_discover, TableUsageDiscovery};
use super::trace_job_discovery::TraceJobDiscovery;
use crate::security_data_hooks::common::{enqueue, worker_job};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::monitor_metric_retention::MonitorMetricRetention;
use ou_workers::catalog::{DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::executors::support::ExecutorDeps;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// Queues one discovery for each project whose databases are read.
pub const DISCOVER_FOR_PROJECTS_JOB: &str = "DataObservability:DiscoverTableUsageForProjects";
/// Reads which services use one project's tables, and which jobs ran from its traces.
pub const DISCOVER_JOB: &str = "DataObservability:DiscoverTableUsage";

/// Runs both halves of `SpanDiscovery.discoverProject` in order: table usage first (logging and
/// retaining any error), then trace job discovery unconditionally, re-returning the table usage
/// error afterwards if it failed.
pub async fn discover_project_spans(
    table_usage: &TableUsageDiscovery,
    trace_jobs: &TraceJobDiscovery<'_>,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> Result<(usize, usize), String> {
    let mut table_usage_error: Option<String> = None;
    let usages = match table_usage.discover_project(project_id, now).await {
        Ok(found) => found,
        Err(error) => {
            tracing::error!(
                "Data Observability: could not read which services use the tables of project {project_id}; its jobs are read all the same: {error}"
            );
            table_usage_error = Some(error);
            0
        }
    };

    let job_events = trace_jobs.discover_project(project_id, now).await?;

    if let Some(error) = table_usage_error {
        return Err(error);
    }

    Ok((usages, job_events))
}

/// Runs [`DISCOVER_FOR_PROJECTS_JOB`] and [`DISCOVER_JOB`].
#[derive(Debug)]
pub struct TableUsageExecutor {
    deps: ExecutorDeps,
}

impl TableUsageExecutor {
    /// Runs them with `deps`.
    pub fn new(deps: ExecutorDeps) -> Self {
        Self { deps }
    }

    async fn queue_for_projects(&self, ctx: &WorkerJobContext) -> Result<usize, HandlerError> {
        let pool = &self.deps.pool;
        let projects = projects_to_discover(pool)
            .await
            .map_err(|error| HandlerError::Failed(error.to_string()))?;
        let mut queued = 0;
        for project_id in projects {
            if ctx.deadline.has_passed() {
                break;
            }
            let job = worker_job(
                DISCOVER_JOB,
                json!({ "projectId": project_id.to_string() }),
                Duration::ZERO,
                Some(format!("data-observability-usage-{project_id}")),
            );
            let what = format!("Data Observability: could not queue the table usage discovery of project {project_id}:");
            queued += usize::from(enqueue(Some(pool), &job, &what).await);
        }
        Ok(queued)
    }

    async fn discover(&self, project_id: Uuid) -> Result<(usize, usize), HandlerError> {
        let Some(clickhouse) = self.deps.clickhouse.clone() else {
            return Err(HandlerError::Failed(
                "Data Observability cannot read which services use a table: the telemetry database is not reachable from this process.".to_string(),
            ));
        };
        let writer = ClickHouseMetricRowsWriter::new(
            clickhouse.clone(),
            Some(MetricCatalog {
                pool: self.deps.pool.clone(),
                service: Arc::clone(&self.deps.service),
                valkey: self.deps.valkey.clone(),
            }),
        );
        let table_usage = TableUsageDiscovery {
            pool: self.deps.pool.clone(),
            clickhouse: clickhouse.clone(),
            cache: Some(self.deps.cache.clone()),
        };
        let trace_jobs = TraceJobDiscovery {
            pool: &self.deps.pool,
            service: &self.deps.service,
            clickhouse: &clickhouse,
            writer: &writer as &dyn MetricRowsWriter,
            retention: MonitorMetricRetention::shared(),
        };
        discover_project_spans(&table_usage, &trace_jobs, project_id, Utc::now())
            .await
            .map_err(HandlerError::Failed)
    }
}

#[async_trait]
impl DomainJobExecutor for TableUsageExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let (records, summary) = if spec.name == DISCOVER_FOR_PROJECTS_JOB {
            let queued = self.queue_for_projects(ctx).await?;
            (
                queued,
                format!("Queued the table usage discovery of {queued} projects"),
            )
        } else {
            let data = ctx.payload.get("data").unwrap_or(&ctx.payload);
            let project_id = data
                .get("projectId")
                .and_then(Value::as_str)
                .and_then(|id| Uuid::parse_str(id).ok());
            match project_id {
                Some(project_id) => {
                    let (usages, job_events) = self.discover(project_id).await?;
                    (
                        usages + job_events,
                        format!(
                            "Project {project_id}: {usages} uses of its tables by services, {job_events} trace job events"
                        ),
                    )
                }
                None => (0, "The job names no project".to_string()),
            }
        };
        Ok(JobExecutionResult {
            records_processed: u64::try_from(records).unwrap_or(u64::MAX),
            summary,
        })
    }
}
