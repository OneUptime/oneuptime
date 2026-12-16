//! The Worker jobs of an import: `ToolImport:RunToolImport` reads a tool or
//! makes what was chosen; `ToolImport:SweepStaleToolImports` fails runs that
//! went quiet and expires old previews.

use super::catalog::definition;
use super::http::{CatalogTransport, RealPacer};
use super::runs::{execute_run, run_id_of, sweep, ExecuteDeps, ExecuteOutcome, RunSettings};
use super::types::ToolImportSource;
use crate::state::{
    blocks_private_addresses_from_env, free_plan_active_monitor_limit_from_env,
    subscription_plans_from_env,
};
use async_trait::async_trait;
use ou_workers::catalog::{DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::ExecutorDeps;
use std::sync::Arc;

/// The settings a worker's runs read, from the server's environment.
pub fn run_settings(deps: &ExecutorDeps) -> RunSettings {
    RunSettings {
        encryption_secret: deps.service.encryption_secret().to_string(),
        previous_encryption_secret: deps.env.previous_encryption_secret(),
        billing_enabled: deps.billing_enabled,
        subscription_plans: subscription_plans_from_env(&deps.env),
        free_plan_active_monitor_limit: free_plan_active_monitor_limit_from_env(&deps.env),
        blocks_private_addresses: blocks_private_addresses_from_env(
            &deps.env,
            deps.billing_enabled,
        ),
    }
}

/// The hosts every tool is read from.
fn catalog_hosts() -> Vec<String> {
    ToolImportSource::ALL
        .iter()
        .flat_map(|source| {
            definition(*source)
                .hosts
                .iter()
                .map(|host| (*host).to_string())
        })
        .collect()
}

/// What a run needs on a worker, calling the tools' own APIs.
pub fn execute_deps(deps: &ExecutorDeps) -> ExecuteDeps {
    ExecuteDeps {
        pool: deps.pool.clone(),
        service: Arc::clone(&deps.service),
        settings: run_settings(deps),
        transport: Arc::new(CatalogTransport::new(catalog_hosts())),
        guards_given_addresses: true,
        pacer: Arc::new(RealPacer),
    }
}

/// `ToolImport:RunToolImport`.
#[derive(Debug)]
pub struct RunToolImportExecutor {
    deps: ExecutorDeps,
}

impl RunToolImportExecutor {
    /// The executor over `deps`.
    pub fn new(deps: ExecutorDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl DomainJobExecutor for RunToolImportExecutor {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let Some(run_id) = run_id_of(&ctx.payload) else {
            return Err(HandlerError::Failed(
                "The job names no import run.".to_string(),
            ));
        };
        let outcome = execute_run(&execute_deps(&self.deps), &run_id)
            .await
            .map_err(|error| HandlerError::Failed(error.to_string()))?;
        let summary = match outcome {
            ExecuteOutcome::Read => format!("Read the tool of import {run_id}"),
            ExecuteOutcome::Imported => format!("Imported what was chosen in import {run_id}"),
            ExecuteOutcome::Failed(message) => format!("Import {run_id} failed: {message}"),
            ExecuteOutcome::Stopped => format!("Import {run_id} was stopped while it ran"),
            ExecuteOutcome::Nothing => format!("Import {run_id} had nothing to do"),
        };
        Ok(JobExecutionResult {
            records_processed: 1,
            summary,
        })
    }
}

/// `ToolImport:SweepStaleToolImports`.
#[derive(Debug)]
pub struct SweepToolImportsExecutor {
    deps: ExecutorDeps,
}

impl SweepToolImportsExecutor {
    /// The executor over `deps`.
    pub fn new(deps: ExecutorDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl DomainJobExecutor for SweepToolImportsExecutor {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        _ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let summary = sweep(&self.deps.pool, chrono::Utc::now())
            .await
            .map_err(|error| HandlerError::Failed(error.to_string()))?;
        Ok(JobExecutionResult {
            records_processed: summary.failed + summary.expired,
            summary: format!(
                "Failed {} import runs that went quiet and expired {} previews",
                summary.failed, summary.expired
            ),
        })
    }
}
