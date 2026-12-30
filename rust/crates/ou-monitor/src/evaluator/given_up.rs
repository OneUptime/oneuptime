//! What is said of something that OneUptime could not do however often it tried: judge a message
//! that was sent to a monitor, once, or write an incident or an alert that a check decided to open
//! (#17754). Nobody was paged for it, so the monitor's owners are told, and its log says so.

use super::opening::not_opened;
use super::*;
use crate::evaluation_events::{NotOpened, RecordEvent};
use crate::records::WaitingRecord;
use ou_jobs::JobError;
use ou_workers::executors::monitors::{not_judged_job, not_opened_job};

impl PgMonitorEvaluator {
    /// Gives up a message, as [`Self::give_up_check`] gives up a check, and has the owners of its
    /// monitor told. An error when they cannot be: it is not given up yet.
    pub(crate) async fn give_up_message(
        &self,
        monitor_id: Option<Uuid>,
        error: &str,
    ) -> Result<(), JobError> {
        if let Some((monitor_id, queue)) = monitor_id.zip(self.records.queue()) {
            queue.enqueue(&not_judged_job(monitor_id)).await?;
        }
        self.give_up_check(monitor_id, error).await;
        Ok(())
    }

    /// Gives up a record of a monitor of `monitor_type` that waited to be written, the last time
    /// for `error`. An error when the monitor's owners cannot be told: it is not given up yet.
    pub(crate) async fn give_up_record(
        &self,
        waiting: &WaitingRecord,
        monitor_type: &str,
        error: &RecordsError,
    ) -> Result<(), JobError> {
        let record = &waiting.record;
        let (kind, monitor_id) = (record.kind, record.monitor_id);
        let (noun, tries) = (kind.noun(), waiting.tries);
        tracing::error!(
            record_id = %record.id,
            "{monitor_id} - Failed to create {noun} in {tries} more tries; giving up on it: {error}"
        );
        if let Some(queue) = self.records.queue() {
            let what = not_opened(kind, record.title());
            let notice = not_opened_job(monitor_id, &what, &record.source);
            queue.enqueue(&notice).await?;
        }
        let Some(writer) = &self.monitor_log else {
            return Ok(());
        };
        let now = Utc::now();
        let mut summary = MonitorEvaluationSummary::new(now);
        let (series, error) = (record.series(), error.in_words());
        let event = RecordEvent {
            kind,
            criteria_id: None,
            series: series.as_deref(),
            at: now,
        };
        summary.push_event(event.not_opened(NotOpened::Failed(&error)));
        let entry = MonitorLogRecord {
            project_id: record.project_id,
            monitor_id,
            evaluated_at: now,
            // The record keeps of its check what may be kept.
            keep_response_content: true,
            retention_days: read_monitor_log_retention_days(&self.pool).await,
            check_payload: record.check(),
            monitor_summary: json!({
                "monitorId": monitor_id.to_string(),
                "monitorType": monitor_type,
                "projectId": record.project_id.to_string(),
                "evaluatedAt": now.to_rfc3339(),
            }),
            evaluation_details: json!({}),
            evaluation_summary: Some(summary),
            monitor_type: Some(monitor_type.to_string()),
            configured_destination: None,
            is_not_evaluated: false,
        };
        if let Err(error) = writer.write_log(&entry).await {
            tracing::warn!(
                %monitor_id,
                %error,
                "a record that was given up could not be listed in its monitor's log"
            );
        }
        Ok(())
    }
}
