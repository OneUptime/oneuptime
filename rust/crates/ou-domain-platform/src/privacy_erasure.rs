//! GDPR / personal data erasure executors (`#14442`, `#14511`):
//! - `SecurityEvents:EraseUsers` (`SecurityUserErasureRequest`)
//!
//! Session replay's erasure (`Rum:ProcessSessionErasureRequests`) is
//! `ou-telemetry-jobs`' (`rum::erasure`).
//!
//! Delegates `SecurityEvents:EraseUsers` to [`crate::security_user_erasure`], which
//! implements Node's full `SecurityUserErasure.ts` pipeline (vault token restoration,
//! vault deletion, threat-intel stamp rewrites, Detection Findings rewrites, Postgres
//! detections/cases/entity risk/AI actions/playbook runs, Alert/Incident fingerprint,
//! STIX, confidence & priority/severity re-derivation, multi-tick mutation verification,
//! and owner notification on failure).

use crate::security_user_erasure::{
    process_open_requests_with_options, SecurityUserErasureOptions,
};
use async_trait::async_trait;
use ou_workers::catalog::{DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::ExecutorDeps;

// ============================================================================
// Worker Executor
// ============================================================================

/// `DomainJobExecutor` for `SecurityEvents:EraseUsers`.
#[derive(Debug)]
pub struct SecurityUserErasureExecutor {
    deps: ExecutorDeps,
}

impl SecurityUserErasureExecutor {
    /// Creates a new executor backed by `deps`.
    pub fn new(deps: ExecutorDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl DomainJobExecutor for SecurityUserErasureExecutor {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let options = SecurityUserErasureOptions {
            deadline: ctx.deadline.clone(),
            ..SecurityUserErasureOptions::default()
        };
        let summary = process_open_requests_with_options(&self.deps, &options)
            .await
            .map_err(HandlerError::Failed)?;
        Ok(JobExecutionResult {
            records_processed: summary.requests_processed,
            summary: format!(
                "Processed {} security user erasure requests ({} completed, {} failed)",
                summary.requests_processed, summary.requests_completed, summary.requests_failed
            ),
        })
    }
}
