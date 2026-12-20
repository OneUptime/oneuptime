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
    process_open_requests, process_open_requests_with_options, SecurityUserErasureOptions,
    MAX_ERASURE_ATTEMPTS as FULL_MAX_ATTEMPTS,
};
use async_trait::async_trait;
use ou_workers::catalog::{DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::ExecutorDeps;
use sqlx::PgPool;

/// Maximum retry attempts for a failing erasure request before marking `Failed`.
pub const MAX_ERASURE_ATTEMPTS: u32 = FULL_MAX_ATTEMPTS as u32;

/// Summary returned by [`process_security_user_erasure_requests`].
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SecurityUserErasureSummary {
    /// Total requests inspected in this tick.
    pub requests_processed: u64,
    /// Requests verified clean and marked `Completed`.
    pub requests_completed: u64,
    /// Requests that failed and were left retryable or marked `Failed`.
    pub requests_failed: u64,
}

/// Processes all open `"SecurityUserErasureRequest"` rows with production timing defaults.
pub async fn process_security_user_erasure_requests(
    deps: &ExecutorDeps,
) -> Result<SecurityUserErasureSummary, String> {
    let summary = process_open_requests(deps).await?;
    Ok(SecurityUserErasureSummary {
        requests_processed: summary.requests_processed,
        requests_completed: summary.requests_completed,
        requests_failed: summary.requests_failed,
    })
}

/// Re-queues `"SecurityUserErasureRequest"` rows that were previously stamped
/// `'Completed'` as a no-op with zero work performed while still carrying `userToErase`
/// or `tokens`.
pub async fn requeue_falsely_completed_user_erasure_requests(pool: &PgPool) -> Result<u64, String> {
    let res = sqlx::query(
        r#"UPDATE "SecurityUserErasureRequest"
           SET "status" = 'Pending',
               "completedAt" = NULL,
               "failureReason" = NULL,
               "updatedAt" = NOW()
           WHERE "deletedAt" IS NULL
             AND "status" = 'Completed'
             AND ("userToErase" IS NOT NULL OR ("tokens" IS NOT NULL AND jsonb_array_length("tokens") > 0))
             AND COALESCE("vaultEntriesDeleted", 0) = 0
             AND COALESCE("eventsUnnamed", 0) = 0
             AND COALESCE("casesUnnamed", 0) = 0"#,
    )
    .execute(pool)
    .await
    .map_err(|err| format!("Failed to requeue SecurityUserErasureRequest rows: {err}"))?;
    Ok(res.rows_affected())
}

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
