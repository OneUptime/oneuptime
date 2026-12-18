//! What a write of a project tells ingest on the server that saved it (Node's
//! `ProjectService.onUpdateSuccess`): a changed ingestion budget, rate limit or signal share is
//! held from the next batch (`TelemetryIngestionBudgetSettings.clearProjectCache`), and so are
//! the project's team and label budgets, which are held to it (`forgetProject`); a project that
//! starts or stops publishing its usage as metrics is counted so from the next batch
//! (`forgetProject`). Every other server reads them again when what it read expires.

use crate::budget_gate::forget_project_budgets;
use crate::ingest_attribution::settings::forget_attribution_settings;
use async_trait::async_trait;
use ou_db_pg::{DbError, HookContext, ModelHooks, OnUpdate};
use uuid::Uuid;

/// The columns of a project that set its ingestion budgets
/// (`TELEMETRY_INGESTION_BUDGET_PROJECT_ALL_COLUMN_NAMES`): each signal's daily budget and rate
/// limit, the totals, and each signal's share of the total.
pub const PROJECT_BUDGET_COLUMNS: [&str; 17] = [
    "logsDailyIngestionBudgetInGB",
    "tracesDailyIngestionBudgetInGB",
    "metricsDailyIngestionBudgetInGB",
    "profilesDailyIngestionBudgetInGB",
    "securityEventsDailyIngestionBudgetInGB",
    "logsIngestionRateLimitInMBPerSecond",
    "tracesIngestionRateLimitInMBPerSecond",
    "metricsIngestionRateLimitInMBPerSecond",
    "profilesIngestionRateLimitInMBPerSecond",
    "securityEventsIngestionRateLimitInMBPerSecond",
    "totalDailyIngestionBudgetInGB",
    "totalIngestionRateLimitInMBPerSecond",
    "projectLogsDailyIngestionBudgetInGB",
    "projectTracesDailyIngestionBudgetInGB",
    "projectMetricsDailyIngestionBudgetInGB",
    "projectProfilesDailyIngestionBudgetInGB",
    "projectSecurityEventsDailyIngestionBudgetInGB",
];

/// The column that says whether a project's usage is published as metrics.
const PUBLISHES_USAGE_METRICS: &str = "publishTelemetryUsageMetrics";

/// The hooks a write of a project runs, after its own, for ingest.
#[derive(Debug, Clone, Copy, Default)]
pub struct ProjectIngestHooks;

#[async_trait]
impl ModelHooks for ProjectIngestHooks {
    /// A project written: what its write changed of how ingest holds and counts its batches
    /// applies from the next batch of this server. A column sent, even to clear it, is a change
    /// (`isTouched`).
    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if updated_ids.is_empty() {
            return Ok(());
        }
        let data = &on_update.update_by.data;
        if PROJECT_BUDGET_COLUMNS
            .iter()
            .any(|column| data.contains_key(*column))
        {
            forget_project_budgets();
            forget_attribution_settings();
        } else if data.contains_key(PUBLISHES_USAGE_METRICS) {
            forget_attribution_settings();
        }
        Ok(())
    }
}
