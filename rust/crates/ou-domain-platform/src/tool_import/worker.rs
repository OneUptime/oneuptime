//! The Worker jobs of an import: `ToolImport:RunToolImport` reads a tool or
//! makes what was chosen; `ToolImport:SweepStaleToolImports` fails runs that
//! went quiet and expires old previews.

use super::catalog::definition;
use super::http::{CatalogTransport, RealPacer};
use super::runs::{
    execute_run, run_id_of, sweep, ExecuteDeps, ExecuteOutcome, RunSettings, RUN_TOOL_IMPORT_JOB,
};
use super::types::ToolImportSource;
use crate::data_observability::watched_tables::PaysAsItGoes;
use crate::state::{
    blocks_private_addresses_from_env, free_plan_active_monitor_limit_from_env,
    subscription_plans_from_env,
};
use async_trait::async_trait;
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::ExecutorDeps;
use std::sync::Arc;

/// The settings a worker's runs read, from the server's environment; how a
/// project's way to pay is read comes with the job ([`register_run_job`]).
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
        pays_as_it_goes: None,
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
    pays_as_it_goes: Option<Arc<dyn PaysAsItGoes>>,
}

impl RunToolImportExecutor {
    /// The executor over `deps`, which reads a project's way to pay from
    /// `pays_as_it_goes`; none where billing is off.
    pub fn new(deps: ExecutorDeps, pays_as_it_goes: Option<Arc<dyn PaysAsItGoes>>) -> Self {
        Self {
            deps,
            pays_as_it_goes,
        }
    }
}

/// Runs imports with a project's way to pay read from `pays_as_it_goes`, as
/// their previews read it: what a server composes once it knows how that is
/// read, in place of the job [`crate::register_executors`] registers.
pub fn register_run_job(
    registry: &mut DomainExecutorRegistry,
    deps: &ExecutorDeps,
    pays_as_it_goes: Option<Arc<dyn PaysAsItGoes>>,
) {
    registry.register_job(
        RUN_TOOL_IMPORT_JOB,
        Arc::new(RunToolImportExecutor::new(deps.clone(), pays_as_it_goes)),
    );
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
        let mut run_deps = execute_deps(&self.deps);
        run_deps.settings.pays_as_it_goes = self.pays_as_it_goes.clone();
        let outcome = execute_run(&run_deps, &run_id)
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

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use ou_cache::LocalCacheBackend;
    use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
    use ou_workers::catalog::core_job_catalog;
    use ou_workers::execution::JobDeadline;
    use ou_workers::queues::QueueName;
    use serde_json::json;
    use uuid::Uuid;

    #[tokio::test]
    async fn run_and_sweep_tool_import_executors_work_against_live_pg(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let deps = ExecutorDeps::new(pool.clone(), service, Arc::new(LocalCacheBackend::new(16)));

        let settings = run_settings(&deps);
        assert_eq!(settings.billing_enabled, deps.billing_enabled);
        let exec_deps = execute_deps(&deps);
        assert!(exec_deps.guards_given_addresses);
        assert!(!catalog_hosts().is_empty());

        let spec = &core_job_catalog()[0];
        let run_exec = RunToolImportExecutor::new(deps.clone(), None);

        // Missing runId fails with exact message.
        let empty_ctx = WorkerJobContext::new(
            "job-missing-id",
            QueueName::Worker,
            json!({}),
            JobDeadline::new(None),
        );
        let err = run_exec.execute(spec, &empty_ctx).await.err();
        assert!(err
            .map(|e| e.to_string())
            .unwrap_or_default()
            .contains("names no import run"));

        // Unknown runId completes cleanly with Nothing outcome.
        let missing_run_id = Uuid::new_v4();
        let ctx = WorkerJobContext::new(
            "job-unknown-run",
            QueueName::Worker,
            json!({ "runId": missing_run_id.to_string() }),
            JobDeadline::new(None),
        );
        let out = run_exec.execute(spec, &ctx).await?;
        assert_eq!(out.records_processed, 1);
        assert!(out.summary.contains("had nothing to do"), "{}", out.summary);

        // Seed a project and an expired ReadyToReview ToolImportRun, then run sweep executor.
        let project_id = Uuid::new_v4();
        let run_id = Uuid::new_v4();
        let slug = format!("ti-worker-{}", project_id.simple());
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, 'Worker Sweep Test', $2, NOW(), NOW())"#,
        )
        .bind(project_id)
        .bind(&slug)
        .execute(&pool)
        .await?;

        let old_updated = Utc::now() - chrono::Duration::hours(30);
        sqlx::query(
            r#"INSERT INTO "ToolImportRun"
                 ("_id", "version", "projectId", "source", "status", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'PagerDuty', 'ReadyToReview', $3, $3)"#,
        )
        .bind(run_id)
        .bind(project_id)
        .bind(old_updated)
        .execute(&pool)
        .await?;

        let sweep_exec = SweepToolImportsExecutor::new(deps);
        let sweep_ctx = WorkerJobContext::new(
            "job-sweep",
            QueueName::Worker,
            json!({}),
            JobDeadline::new(None),
        );
        let sweep_out = sweep_exec.execute(spec, &sweep_ctx).await?;
        assert!(sweep_out.records_processed >= 1);
        assert!(
            sweep_out.summary.contains("expired"),
            "{}",
            sweep_out.summary
        );

        // Verify the expired preview row transitioned to Expired in PG.
        let status: Option<String> =
            sqlx::query_scalar(r#"SELECT "status" FROM "ToolImportRun" WHERE "_id" = $1"#)
                .bind(run_id)
                .fetch_optional(&pool)
                .await?;
        assert_eq!(status.as_deref(), Some("Expired"));
        Ok(())
    }
}
