//! Imports of discovered hosts (Network > Discovery > Review Results > Import), run as jobs, and
//! their backstop ([`crate::network_import::runner`]):
//!
//! - `NetworkDeviceDiscovery:RunDiscoveryImports` runs a project's imports, one at a time, host
//!   by host, as the person who asked;
//! - `NetworkDeviceDiscovery:SweepDiscoveryImports`, every minute, picks up what a worker that
//!   died mid-import, or a job that was lost, left behind.

use crate::network_alert_policy_engine::MonitorPlanCheck;
use crate::network_controller_device_add::PgPersonProps;
use crate::network_import::runner::{self, ImportRunner, RunnerTiming};
use crate::network_import::store;
use async_trait::async_trait;
use chrono::Utc;
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::executors::support::failed;
use ou_workers::ExecutorDeps;
use serde_json::Value;
use std::sync::Arc;
use uuid::Uuid;

pub use crate::network_import::store::RUN_DISCOVERY_IMPORTS;

/// Node's name of the sweep.
pub const SWEEP_DISCOVERY_IMPORTS: &str = "NetworkDeviceDiscovery:SweepDiscoveryImports";

fn project_of(payload: &Value) -> Option<Uuid> {
    let data = payload.get("data").unwrap_or(payload);
    data.get("projectId")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id.trim()).ok())
}

#[derive(Debug)]
struct RunDiscoveryImports {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for RunDiscoveryImports {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let Some(project_id) = project_of(&ctx.payload) else {
            tracing::warn!("{RUN_DISCOVERY_IMPORTS}: a job that names no project was dropped.");
            return Ok(JobExecutionResult {
                records_processed: 0,
                summary: "A job to run discovery imports that names no project was dropped."
                    .to_string(),
            });
        };
        let deps = &self.deps;
        let plans = MonitorPlanCheck::from_env(&deps.env, deps.billing_enabled);
        let person = PgPersonProps::new(deps.pool.clone(), &deps.env, deps.billing_enabled);
        let runner = ImportRunner {
            service: &deps.service,
            pool: &deps.pool,
            plans: &plans,
            person: &person,
            timing: RunnerTiming::default(),
        };
        let ran = runner
            .run_project(project_id, &ctx.deadline)
            .await
            .map_err(failed)?;
        Ok(JobExecutionResult {
            records_processed: ran,
            summary: format!("Ran {ran} discovery import(s)."),
        })
    }
}

#[derive(Debug)]
struct SweepDiscoveryImports {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for SweepDiscoveryImports {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        _ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let pool = &self.deps.pool;
        let now = Utc::now();
        let sweep = runner::sweep(pool, now).await.map_err(failed)?;
        let occasion = format!("sweep-{}", now.timestamp() / 60);
        for project_id in &sweep.projects {
            if let Err(err) = store::enqueue_job(pool, *project_id, &occasion).await {
                tracing::error!(
                    "Discovery import: could not queue project {project_id} again: {err}"
                );
            }
        }
        Ok(JobExecutionResult {
            records_processed: sweep.resumed + sweep.failed,
            summary: format!(
                "Picked up {} discovery import(s) again and failed {}; queued the imports of {} project(s).",
                sweep.resumed,
                sweep.failed,
                sweep.projects.len()
            ),
        })
    }
}

/// Puts the discovery import jobs on the worker's executors.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    registry.register_job(
        RUN_DISCOVERY_IMPORTS,
        Arc::new(RunDiscoveryImports { deps: deps.clone() }),
    );
    registry.register_job(
        SWEEP_DISCOVERY_IMPORTS,
        Arc::new(SweepDiscoveryImports { deps: deps.clone() }),
    );
}
