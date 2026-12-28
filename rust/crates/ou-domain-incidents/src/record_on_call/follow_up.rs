//! The pages of a new record, or of a change of one, that a job starts, where the server that wrote
//! it did not, and those of the alerts an incident was declared from, which it ends as it
//! acknowledges them.

use super::changes::RecordChange;
use super::created_handled::tell_that_no_one_was_paged;
use super::quiet_alerts::{is_paged_by_episode, leave_paging_to_episode};
use super::{
    schedule_on_call_policies_for_new_record, schedule_on_call_policies_of_reopened_episode,
    tell_on_call_rules, ScheduledRecordPolicies,
};
use crate::escalation::TriggeredRecordKind;
use crate::hooks::DeclaredAlerts;
use crate::policy_runs::run_message::{
    refresh_on_call_policy_run_message_now, runs_of_record, RunMessageConfig,
};
use async_trait::async_trait;
use ou_db_pg::on_call_run_feed::{OnCallRunFeedNews, OnCallRunFeedRelay};
use ou_db_pg::PgService;
use ou_model_hooks::record_entries::RecordFeeds;
use ou_workers::RecordOnCallPolicyStarter;
use serde_json::Value;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// Starts the on-call policies of new incidents, alerts and episodes for `RecordCreatedFollowUp`,
/// and those that a change of one starts for `RecordChangedPaging`. Moves the alerts an incident was
/// declared from for `DeclaredAlertsFollowUp`.
#[derive(Debug)]
pub struct FollowUpPaging {
    pool: PgPool,
    service: Arc<PgService>,
    feeds: RecordFeeds,
    run_feed: OnCallRunFeedRelay,
    run_starter: super::RunStarterRelay,
    first_responder: super::FirstResponder,
}

impl FollowUpPaging {
    /// Has `first_responder` say whether OneUptime AI may respond first to a new record. Without
    /// it, it never may.
    pub fn with_first_responder(mut self, first_responder: super::FirstResponder) -> Self {
        self.first_responder = first_responder;
        self
    }

    /// Has `run_starter` page the runs of a change at once.
    pub fn with_run_starter(mut self, run_starter: super::RunStarterRelay) -> Self {
        self.run_starter = run_starter;
        self
    }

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
            run_starter: super::RunStarterRelay::default(),
            first_responder: super::FirstResponder::default(),
        }
    }

    /// Tells the feed of a record of the runs it has now, or that nobody is paged about one that
    /// was created already handled. An error when that could not be written, or when there is a
    /// policy without a run: the job runs again then, and does what is left.
    async fn tell_started(
        &self,
        kind: TriggeredRecordKind,
        record: (Uuid, Uuid),
        scheduled: ScheduledRecordPolicies,
    ) -> Result<(), String> {
        let did = &scheduled.rules_did;
        tell_on_call_rules(&self.pool, &self.service, kind, record, did).await;
        tell_that_no_one_was_paged(&self.pool, &self.service, kind, record, &scheduled)
            .await
            .map_err(|err| err.to_string())?;
        if let Some(reason) = &scheduled.ai_does_not_hold {
            let (project_id, record_id) = record;
            super::tell_why_ai_does_not_hold(&self.service, kind, project_id, record_id, reason)
                .await;
        }
        for run_id in scheduled.execution_log_ids {
            self.run_feed
                .tell_run(run_id, OnCallRunFeedNews::Created)
                .await;
        }
        match scheduled.not_started {
            0 => Ok(()),
            count => Err(format!(
                "{count} on-call policies of {kind:?} {} could not be started",
                record.1
            )),
        }
    }

    /// A new incident or alert, where enough others opened just before it, looks like an outage:
    /// people take every page that OneUptime AI holds in the project.
    async fn let_held_pages_go_in_an_outage(
        &self,
        kind: TriggeredRecordKind,
        project_id: Uuid,
    ) -> Result<(), String> {
        if !matches!(
            kind,
            TriggeredRecordKind::Incident | TriggeredRecordKind::Alert
        ) {
            return Ok(());
        }
        let released =
            super::release_ai_holds_in_an_outage(&self.pool, project_id, chrono::Utc::now())
                .await
                .map_err(|err| err.to_string())?;
        for run_id in released {
            self.run_feed
                .tell_run(run_id, OnCallRunFeedNews::StartedFromWaiting)
                .await;
        }
        Ok(())
    }

    /// Starts the policies of the episode that a grouping rule opened again for a new incident or
    /// alert, those that its create could not.
    async fn page_reopened_episode(
        &self,
        kind: TriggeredRecordKind,
        record: (Uuid, Uuid),
    ) -> Result<(), String> {
        let episode = schedule_on_call_policies_of_reopened_episode(&self.pool, kind, record)
            .await
            .map_err(|err| err.to_string())?;
        match episode {
            Some(episode) => {
                let (project_id, _) = record;
                self.tell_started(episode.kind, (project_id, episode.id), episode.scheduled)
                    .await
            }
            None => Ok(()),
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
        let record = (project_id, record_id);
        let scheduled = schedule_on_call_policies_for_new_record(
            &self.pool,
            &self.first_responder,
            kind,
            project_id,
            record_id,
            None,
        );
        let own = match scheduled.await {
            Ok(scheduled) => self.tell_started(kind, record, scheduled).await,
            Err(error) => Err(error.to_string()),
        };
        let episode = self.page_reopened_episode(kind, record).await;
        let held = self.let_held_pages_go_in_an_outage(kind, project_id).await;
        own.and(episode).and(held)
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

    async fn draw_run(&self, run_id: Uuid) -> Result<(), String> {
        let config = RunMessageConfig {
            messaging: Some(Arc::clone(&self.feeds.workspace_messaging)),
            dashboard_url: self.feeds.dashboard_url.clone(),
        };
        refresh_on_call_policy_run_message_now(&self.pool, run_id, &config)
            .await
            .map_err(|error| error.to_string())
    }

    async fn is_paged_by_episode(&self, project_id: Uuid, alert_id: Uuid) -> Result<bool, String> {
        let is_left_to_it = is_paged_by_episode(&self.pool, project_id, alert_id)
            .await
            .map_err(|err| err.to_string())?;
        if !is_left_to_it {
            return Ok(false);
        }
        let paged = self
            .page_reopened_episode(TriggeredRecordKind::Alert, (project_id, alert_id))
            .await;
        if let Err(error) = &paged {
            tracing::error!(
                %project_id,
                %alert_id,
                %error,
                "an alert pages for itself: the episode opened again for it does not"
            );
        }
        Ok(paged.is_ok())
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

    async fn page_for_change(&self, change: &Value) -> Result<(), String> {
        let change: RecordChange =
            serde_json::from_value(change.clone()).map_err(|err| err.to_string())?;
        let feed = crate::paging_feed::PagingFeed::new(
            self.pool.clone(),
            Arc::clone(&self.service),
            self.feeds.dashboard_url.clone(),
        )
        .with_workspace_messaging(Arc::clone(&self.feeds.workspace_messaging));
        change
            .page(feed.deps(), &self.run_starter)
            .await
            .map_err(|err| err.to_string())
    }

    async fn go_on_with_declared_alerts(&self, alerts: &Value) -> Result<(), String> {
        let alerts: DeclaredAlerts =
            serde_json::from_value(alerts.clone()).map_err(|err| err.to_string())?;
        alerts.go_on(&self.service, &self.pool).await
    }
}
