//! The pages of a new record that its follow-up job starts, where the record's create did not.

use super::quiet_alerts::{is_paged_by_episode, leave_paging_to_episode};
use super::{schedule_on_call_policies_for_record, tell_on_call_rules};
use crate::escalation::TriggeredRecordKind;
use crate::policy_runs::run_message::runs_of_record;
use async_trait::async_trait;
use ou_db_pg::on_call_run_feed::{OnCallRunFeedNews, OnCallRunFeedRelay};
use ou_db_pg::PgService;
use ou_model_hooks::record_entries::RecordFeeds;
use ou_workers::RecordOnCallPolicyStarter;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// Starts the on-call policies of new incidents, alerts and episodes for `RecordCreatedFollowUp`.
#[derive(Debug)]
pub struct FollowUpPaging {
    pool: PgPool,
    service: Arc<PgService>,
    feeds: RecordFeeds,
    run_feed: OnCallRunFeedRelay,
}

impl FollowUpPaging {
    /// Pages for records of `pool`, writing in their feeds through `service` and `feeds`, and
    /// what becomes of their runs through `run_feed`.
    pub fn new(
        pool: PgPool,
        service: Arc<PgService>,
        feeds: RecordFeeds,
        run_feed: OnCallRunFeedRelay,
    ) -> Self {
        Self {
            pool,
            service,
            feeds,
            run_feed,
        }
    }
}

#[async_trait]
impl RecordOnCallPolicyStarter for FollowUpPaging {
    async fn start_policies_for_record(
        &self,
        record_type: &str,
        project_id: Uuid,
        record_id: Uuid,
    ) -> Result<(), String> {
        let kind = match record_type {
            "Incident" => TriggeredRecordKind::Incident,
            "Alert" => TriggeredRecordKind::Alert,
            "IncidentEpisode" => TriggeredRecordKind::IncidentEpisode,
            "AlertEpisode" => TriggeredRecordKind::AlertEpisode,
            _ => return Ok(()),
        };
        let scheduled =
            schedule_on_call_policies_for_record(&self.pool, kind, project_id, record_id)
                .await
                .map_err(|err| err.to_string())?;
        let (record, did) = ((project_id, record_id), &scheduled.rules_did);
        tell_on_call_rules(&self.pool, &self.service, kind, record, did).await;
        for run_id in scheduled.execution_log_ids {
            self.run_feed
                .tell_run(run_id, OnCallRunFeedNews::Created)
                .await;
        }
        // The job runs again then, and starts those that are left.
        match scheduled.not_started {
            0 => Ok(()),
            count => Err(format!(
                "{count} on-call policies of {record_type} {record_id} could not be started"
            )),
        }
    }

    async fn draw_runs_of_record(&self, record_type: &str, record_id: Uuid) -> Result<(), String> {
        let run_ids = runs_of_record(&self.pool, record_type, record_id)
            .await
            .map_err(|err| err.to_string())?;
        for run_id in run_ids {
            self.run_feed.draw_run(run_id);
        }
        Ok(())
    }

    async fn is_paged_by_episode(&self, project_id: Uuid, alert_id: Uuid) -> Result<bool, String> {
        is_paged_by_episode(&self.pool, project_id, alert_id)
            .await
            .map_err(|err| err.to_string())
    }

    async fn leave_paging_to_episode(
        &self,
        project_id: Uuid,
        alert_id: Uuid,
    ) -> Result<(), String> {
        let alert = (project_id, alert_id);
        leave_paging_to_episode(&self.service, &self.feeds, &self.pool, alert, None)
            .await
            .map_err(|err| err.to_string())
    }
}
