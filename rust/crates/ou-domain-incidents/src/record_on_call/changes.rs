//! What a change of a record sets off: the pages of policies that its on-call rules page only now,
//! of runs that waited until now (#17704), and those that are held though its severity always gets
//! through now, the video calls that a rule asks for only now, the new times of an incident's SLA,
//! and those of its reminders (#17757).
//!
//! The server that writes the change does it at once. In one write with the change it queues a job
//! that does the same, and takes it back when all of it is done. Where the database does not answer
//! in between, or the server stops, the job does the rest.

use super::incident_changes::run_incident_rules_again;
use super::owner_changes::run_owner_rules;
use super::{
    reevaluate_waiting_runs_on_record_change_with_feed, release_ai_holds_on_record_change,
};
use crate::escalation::TriggeredRecordKind;
use crate::hooks::{enqueue_follow_up_job, follow_up_job};
use crate::live_notifications::let_held_pages_through;
use crate::paging_feed::PagingFeedDeps;
use crate::pg::pg_err;
use crate::policy_runs::execute_pending::{
    read_record_lifecycle_state, PendingRecordKind, RecordLifecycleState,
};
use crate::policy_runs::run_starter::RunStarterRelay;
use crate::record_locks::{LockName, LockTimes, RecordLock};
use crate::rule_entries::changed_in_words;
use crate::rules::{recalculate_sla_for_incident, refresh_reminder_schedule, ReminderRecordKind};
use crate::state::{DomainError, EpisodeKind};
use chrono::Utc;
use ou_db_pg::job_with_record::JobWithRecord;
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord};
use ou_workers::consumers::record_created_follow_up::{
    queue_video_calls, RECORD_CHANGED_PAGING_JOB,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{PgConnection, PgPool};
use std::time::Duration;
use uuid::Uuid;

/// How long the server that wrote a change has to page for it before the job does.
const HELD_FOR: Duration = Duration::from_secs(30);

const LOCK_TIMES: LockTimes = LockTimes {
    lasts: Duration::from_secs(2 * 60),
    wait: Duration::from_secs(60),
};

/// Keeps the on-call rules of an incident or alert to one run at a time, as it is created and for
/// each change of it: the next one finds what the one before it started. No change runs an
/// episode's.
pub(super) async fn one_run_of_rules_at_a_time(
    kind: TriggeredRecordKind,
    record_id: Uuid,
) -> Option<RecordLock> {
    let namespace = match kind {
        TriggeredRecordKind::Incident => "incident-rules-on-change",
        TriggeredRecordKind::Alert => "alert-on-call-rules-on-owner-change",
        _ => return None,
    };
    let name = LockName::new(namespace, record_id.to_string());
    Some(RecordLock::take(name, LOCK_TIMES).await)
}

/// What of a record changed that decides who is paged, or reminded of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Changed {
    /// Something that on-call rules match on: a run that waits may page right away now.
    Details,
    /// Its severity, its labels or both: an incident's owner and on-call rules run again as well,
    /// its SLA may be another, and so may the rule that reminds of it.
    SeverityOrLabels { severity: bool, labels: bool },
    /// Whether it is reminded of, and maybe other details with it.
    Reminders { details: bool },
    /// Its owners: an alert's on-call rules run again that ask who owns it.
    Owners,
}

/// Notes that `runs` page because the severity of their record changed: their pages say so. Those
/// of a run whose note is lost say that the record is still open.
pub(super) async fn note_new_severity(pool: &PgPool, runs: &[Uuid]) {
    if runs.is_empty() {
        return;
    }
    let noted = sqlx::query(
        r#"INSERT INTO "ou_runs_for_new_severities" ("run_id")
           SELECT UNNEST($1::uuid[]) ON CONFLICT DO NOTHING"#,
    )
    .bind(runs)
    .execute(pool)
    .await;
    if let Err(error) = noted {
        tracing::warn!(?runs, %error, "Could not note that on-call runs page for a new severity: their pages do not say so.");
    }
}

/// A change of a record that decides who is paged, or reminded of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RecordChange {
    pub(crate) kind: TriggeredRecordKind,
    pub(crate) project_id: Uuid,
    pub(crate) record_id: Uuid,
    pub(crate) changed: Changed,
    /// The update also recorded a state move on the record's timeline, which already queues any
    /// video calls for ongoing states and skips resolved ones (`IncidentService.onUpdateSuccess`,
    /// `#13291`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) state_recorded_by_update: bool,
}

impl RecordChange {
    /// The job that does what the change sets off, to be queued with it. `change_id` tells it from
    /// the record's other changes.
    pub(crate) fn job(&self, change_id: Uuid) -> JobWithRecord {
        let key = format!("record-changed-paging:{}:{change_id}", self.record_id);
        JobWithRecord {
            held_for: HELD_FOR,
            ..follow_up_job(RECORD_CHANGED_PAGING_JOB, json!(self), key)
        }
    }

    /// Pages for the change behind its write, on the server that made it, and does what else it
    /// sets off, so that its `job` has nothing left to do. A failure is logged, and the job does
    /// the rest.
    pub(crate) async fn page_now(
        &self,
        feed: PagingFeedDeps<'_>,
        run_starter: &RunStarterRelay,
        job: &JobWithRecord,
    ) {
        let settled = match self.page(feed, run_starter).await {
            Ok(()) => job.take_back(feed.pool).await,
            Err(error) => {
                tracing::error!(
                    project_id = %self.project_id,
                    record_id = %self.record_id,
                    kind = ?self.kind,
                    %error,
                    "Not all that a change of a record sets off could be done: a job does the rest"
                );
                enqueue_follow_up_job(feed.pool, job.clone()).await;
                job.let_go(feed.pool).await
            }
        };
        if let Err(error) = settled {
            tracing::warn!(
                record_id = %self.record_id,
                %error,
                "The job that goes on with a change of a record could not be reached: it runs by itself"
            );
        }
    }

    /// Pages for the change what is not paged yet, hands `run_starter` the runs, and does what
    /// else it sets off. A step that fails keeps no other from being done; the error says that
    /// something is left.
    pub(super) async fn page(
        &self,
        feed: PagingFeedDeps<'_>,
        run_starter: &RunStarterRelay,
    ) -> Result<(), DomainError> {
        let record = (self.project_id, self.record_id);
        if self.changed == Changed::Owners {
            return run_owner_rules(feed, record, run_starter).await;
        }
        let (pool, kind) = (feed.pool, self.kind);
        let mut done = Ok(());
        if self.changed != (Changed::Reminders { details: false }) {
            let waiting = reevaluate_waiting_runs_on_record_change_with_feed(
                pool,
                Some(feed),
                kind,
                self.project_id,
                self.record_id,
            );
            done = self.start(pool, run_starter, waiting.await).await;
            done = self.let_held_pages_through(pool).await.and(done);
            if kind == TriggeredRecordKind::Incident && !self.state_recorded_by_update {
                done = self.ask_for_video_calls(pool).await.and(done);
            }
        }
        if let Changed::SeverityOrLabels { severity, labels } = self.changed {
            let held = release_ai_holds_on_record_change(
                pool,
                Some(feed),
                kind,
                self.project_id,
                self.record_id,
                Utc::now(),
            );
            done = self.start(pool, run_starter, held.await).await.and(done);
            let what_changed = changed_in_words(severity, labels)
                .filter(|_| kind == TriggeredRecordKind::Incident);
            if let Some(what_changed) = what_changed {
                let changed = (what_changed, severity);
                done = run_incident_rules_again(feed, record, changed, run_starter)
                    .await
                    .and(done);
            }
            if severity && kind == TriggeredRecordKind::Incident {
                done = self.move_sla(feed).await.and(done);
            }
        }
        if matches!(
            self.changed,
            Changed::SeverityOrLabels { .. } | Changed::Reminders { .. }
        ) {
            done = self.refresh_reminders(feed.pool).await.and(done);
        }
        done
    }

    /// Hands `run_starter` the `runs` that waited, and page for the change now.
    async fn start(
        &self,
        pool: &PgPool,
        run_starter: &RunStarterRelay,
        runs: Result<Vec<Uuid>, DomainError>,
    ) -> Result<(), DomainError> {
        let runs = runs?;
        if matches!(
            self.changed,
            Changed::SeverityOrLabels { severity: true, .. }
        ) {
            note_new_severity(pool, &runs).await;
        }
        run_starter.start_in_background(runs);
        Ok(())
    }

    /// Has the pages go out that are held, where the record's severity always gets through now. An
    /// episode's changes do not say whether its severity is among them.
    async fn let_held_pages_through(&self, pool: &PgPool) -> Result<(), DomainError> {
        let Some(kind) = PendingRecordKind::of(self.kind) else {
            return Ok(());
        };
        let_held_pages_through(pool, (self.project_id, kind, self.record_id))
            .await
            .map_err(pg_err("held_pages"))
    }

    /// Has the video calls started that rules ask for on an ongoing incident as it is now
    /// (`IncidentService.startVideoCallsIfOngoing`). Resolved and deleted incidents start none.
    async fn ask_for_video_calls(&self, pool: &PgPool) -> Result<(), DomainError> {
        let kind = PendingRecordKind::Incident;
        match read_record_lifecycle_state(pool, self.project_id, kind, self.record_id).await? {
            RecordLifecycleState::Open | RecordLifecycleState::Acknowledged => {
                let incident = WorkspaceRecord::new(
                    self.project_id.to_string(),
                    WorkspaceEventType::Incident,
                    self.record_id.to_string(),
                );
                queue_video_calls(pool, &incident)
                    .await
                    .map_err(|error| DomainError::Internal(error.to_string()))
            }
            RecordLifecycleState::Resolved | RecordLifecycleState::Deleted => Ok(()),
        }
    }

    /// Moves the SLA of an incident that is not resolved to the rule that asks for its severity.
    async fn move_sla(&self, feed: PagingFeedDeps<'_>) -> Result<(), DomainError> {
        let (pool, project_id, incident_id) = (feed.pool, self.project_id, self.record_id);
        let kind = PendingRecordKind::Incident;
        match read_record_lifecycle_state(pool, project_id, kind, incident_id).await? {
            RecordLifecycleState::Open | RecordLifecycleState::Acknowledged => {
                recalculate_sla_for_incident(pool, feed.service, project_id, incident_id).await
            }
            RecordLifecycleState::Resolved | RecordLifecycleState::Deleted => Ok(()),
        }
    }

    /// Reminds of an incident or an alert as the rule asks for that matches it now, counted from
    /// now on.
    async fn refresh_reminders(&self, pool: &PgPool) -> Result<(), DomainError> {
        let kind = match self.kind {
            TriggeredRecordKind::Incident => ReminderRecordKind::Incident,
            TriggeredRecordKind::Alert => ReminderRecordKind::Alert,
            _ => return Ok(()),
        };
        refresh_reminder_schedule(pool, kind, self.project_id, self.record_id, Utc::now()).await?;
        Ok(())
    }
}

/// Queues on `conn` the job that starts the policies of an episode that wait, where a rule pages for
/// them now that the episode's title or description is another: they are written anew as records
/// join it and leave it, when they name how many it holds (`countIncidentsAdded` and
/// `countAlertsAdded`). None is queued while no policy waits.
pub(crate) async fn queue_pages_of_new_texts(
    conn: &mut PgConnection,
    episodes: EpisodeKind,
    (project_id, episode_id): (Uuid, Uuid),
) -> Result<(), sqlx::Error> {
    let (kind, triggered_by) = match episodes {
        EpisodeKind::Incident => (
            TriggeredRecordKind::IncidentEpisode,
            "triggeredByIncidentEpisodeId",
        ),
        EpisodeKind::Alert => (
            TriggeredRecordKind::AlertEpisode,
            "triggeredByAlertEpisodeId",
        ),
    };
    let does_one_wait: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT EXISTS (
               SELECT 1 FROM "OnCallDutyPolicyExecutionLog"
               WHERE "{triggered_by}" = $1 AND "status" = 'Waiting' AND "deletedAt" IS NULL)"#
    )))
    .bind(episode_id)
    .fetch_one(&mut *conn)
    .await?;
    if !does_one_wait {
        return Ok(());
    }
    let change = RecordChange {
        kind,
        project_id,
        record_id: episode_id,
        changed: Changed::Details,
        state_recorded_by_update: false,
    };
    let job = JobWithRecord {
        held_for: Duration::ZERO,
        ..change.job(Uuid::new_v4())
    };
    job.queue_on(conn).await
}
