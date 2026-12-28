//! What the audit log is told of a run: who started it, who approved, completed or skipped a step
//! of it, and who cancelled it. How far a run comes by itself is no one's change, and in no entry
//! of theirs.

use super::{RunbookExecution, RunbookExecutionEngine};
use chrono::{DateTime, Utc};
use ou_db_pg::{find_table, InteractionProps, PgRow, PgService, RecordChange, UserType};
use ou_model_hooks::runbook_execution::{record_run_failed, record_run_started};
use serde_json::json;
use std::sync::Arc;
use uuid::Uuid;

/// The person who asks as `by`, as a run and its steps name them. An API key's requests name no
/// one, as Node's (`props.userId`).
pub(crate) fn person_of(by: &InteractionProps) -> Option<Uuid> {
    by.user_id
        .as_deref()
        .filter(|_| by.user_type != UserType::Api && by.api_key_id.is_none())
        .and_then(|id| Uuid::parse_str(id).ok())
}

fn steps_of(run: &RunbookExecution) -> PgRow {
    PgRow::from_iter([("stepExecutions".to_string(), json!(run.step_executions))])
}

fn steps_and_status_of(run: &RunbookExecution) -> PgRow {
    let mut columns = steps_of(run);
    columns.insert("status".to_string(), json!(run.status));
    columns
}

impl RunbookExecutionEngine {
    /// Tells the audit log through `records` who starts a run, moves one along or cancels one.
    pub fn set_records(&self, records: Arc<PgService>) {
        *self.records.write() = Some(records);
    }

    /// Returns the attached `PgService` used for audit logging, if any.
    pub(super) fn audit_records(&self) -> Option<Arc<PgService>> {
        self.records.read().clone()
    }

    /// Tells the audit log that `by` started `run`, which is written.
    pub(super) async fn record_start(&self, run: &RunbookExecution, by: &InteractionProps) {
        let records = self.records.read().clone();
        if let Some(records) = records {
            record_run_started(&records, (run.id, run.project_id), by).await;
        }
    }

    /// Tells the audit log that OneUptime failed `run` from `status_before`.
    pub(super) async fn record_failed(
        &self,
        run: &RunbookExecution,
        status_before: &str,
        failed_at: DateTime<Utc>,
        reason: &str,
    ) {
        let records = self.records.read().clone();
        if let Some(records) = records {
            record_run_failed(
                &records,
                (run.id, run.project_id),
                status_before,
                failed_at,
                reason,
            )
            .await;
        }
    }

    /// Tells the audit log what `by` did to a step: the run was as `before` and is as `after`. That
    /// the run goes on after it is not told, for that is what the run does.
    pub(super) async fn record_step(
        &self,
        before: &RunbookExecution,
        after: &RunbookExecution,
        by: &InteractionProps,
    ) {
        let (id, project) = (after.id, Some(after.project_id));
        let change = RecordChange::new(id, project, Some(steps_of(before)), steps_of(after));
        self.record_change(change, by).await;
    }

    /// Tells the audit log that `by` cancelled a run, and which of its steps never ran for it. A
    /// run's status is told here although only OneUptime writes it: this time somebody asked.
    pub(super) async fn record_cancel(
        &self,
        before: &RunbookExecution,
        after: &RunbookExecution,
        by: &InteractionProps,
    ) {
        let was = Some(steps_and_status_of(before));
        let is = steps_and_status_of(after);
        let change = RecordChange::new(after.id, Some(after.project_id), was, is);
        self.record_change(change.telling(&["status"]), by).await;
    }

    async fn record_change(&self, change: RecordChange, by: &InteractionProps) {
        let records = self.records.read().clone();
        if let (Some(records), Some(runs)) = (records, find_table("RunbookExecution")) {
            records.record_update_in_audit_log(runs, change, by).await;
        }
    }
}
