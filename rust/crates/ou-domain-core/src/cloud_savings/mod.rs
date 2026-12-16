//! Savings changes made in a customer's cloud, and the off-hours schedules that make them
//! (Node's `Server/Utils/CloudSavings`): the two jobs `CloudSavings:RunOffHoursSchedules`
//! and `CloudSavings:StepActions`.
//!
//! An off-hours schedule stops the non-production instances and databases its tag picks
//! when working hours end, and starts again what it stopped when they begin. Each stop is a
//! `CloudSavingsAction`, made and taken back in steps by [`runner`]. What a schedule
//! stopped is started again at its time even when the schedule was switched off or
//! deleted; when it cannot be, the change says why on the resource's timeline and on
//! Cloud > Savings, and the resource's owners are emailed ([`notify`]).
//!
//! The clouds' calls ([`aws`], [`azure`], [`gcp`]) stop and start instances (and, on AWS,
//! RDS databases), the two kinds a schedule makes. A change of another kind (a resize, a
//! clean-up) that is met half made fails, saying that this server does not make it yet.
//!
//! The Dashboard's savings routes ([`api`]) offer a saving's change, ask for it, approve,
//! dismiss and undo it ([`actions`], decided by the resource's [`owners`] on the change
//! [`plan`] reads off the saving), and read the Savings page's strip and a schedule's
//! preview ([`summary`]).

pub mod actions;
pub mod api;
pub mod aws;
pub mod azure;
pub mod cloud;
pub mod clouds;
pub mod environment;
pub mod feed;
pub mod gcp;
pub mod hours;
pub mod notify;
pub mod owners;
pub mod plan;
pub mod runner;
pub mod scheduler;
pub mod summary;
pub mod target;
pub mod xml;

use async_trait::async_trait;
use chrono::Utc;
use clouds::Clouds;
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::executors::support::failed;
use ou_workers::ExecutorDeps;
use runner::Engine;
use std::sync::Arc;

/// The job that runs every off-hours schedule, every five minutes.
pub const RUN_OFF_HOURS_SCHEDULES_JOB: &str = "CloudSavings:RunOffHoursSchedules";
/// The job that steps every savings change, every minute.
pub const STEP_ACTIONS_JOB: &str = "CloudSavings:StepActions";

/// The runner for the server's jobs: its database, the real clouds, its mail service.
pub fn engine_of(deps: &ExecutorDeps) -> Result<Engine, String> {
    Ok(Engine::new(
        deps.pool.clone(),
        Clouds::new(Arc::clone(&deps.env))?,
        deps.service.encryption_secret().to_string(),
        deps.env.get_non_empty("ENCRYPTION_SECRET_PREVIOUS"),
        Some(deps.effective_mail_service()),
    ))
}

#[derive(Debug)]
struct RunOffHoursSchedules {
    engine: Result<Engine, String>,
}

#[async_trait]
impl DomainJobExecutor for RunOffHoursSchedules {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let engine = self
            .engine
            .as_ref()
            .map_err(|e| HandlerError::Failed(e.clone()))?;
        let acted = engine
            .run_all_schedules(Utc::now(), Some(&ctx.deadline))
            .await
            .map_err(failed)?;
        Ok(JobExecutionResult {
            records_processed: acted,
            summary: format!(
                "Off-hours schedules stopped or started resources in {acted} schedule(s)."
            ),
        })
    }
}

#[derive(Debug)]
struct StepActions {
    engine: Result<Engine, String>,
}

#[async_trait]
impl DomainJobExecutor for StepActions {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let engine = self
            .engine
            .as_ref()
            .map_err(|e| HandlerError::Failed(e.clone()))?;
        let stepped = engine
            .run_due(Utc::now(), Some(&ctx.deadline))
            .await
            .map_err(failed)?;
        Ok(JobExecutionResult {
            records_processed: stepped,
            summary: format!("Stepped {stepped} savings change(s)."),
        })
    }
}

/// Puts the two savings jobs on the worker's executors.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    // One runner for both jobs, so they share the AWS sessions and tokens they keep.
    let engine = engine_of(deps);
    registry.register_job(
        RUN_OFF_HOURS_SCHEDULES_JOB,
        Arc::new(RunOffHoursSchedules {
            engine: engine.clone(),
        }),
    );
    registry.register_job(STEP_ACTIONS_JOB, Arc::new(StepActions { engine }));
}
