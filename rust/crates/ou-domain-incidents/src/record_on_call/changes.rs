//! The pages that a change of a record starts (#17704): those of policies that its on-call rules
//! page only now, and those of runs that waited until now.
//!
//! The server that writes the change pages for it at once. In one write with the change it queues
//! a job that does the same, and takes it back when every page is on its way. Where the database
//! does not answer in between, or the server stops, the job starts the rest.

use super::incident_changes::run_incident_rules_again;
use super::owner_changes::run_owner_rules;
use super::{
    reevaluate_waiting_runs_on_record_change_with_feed, release_ai_holds_on_record_change,
};
use crate::escalation::TriggeredRecordKind;
use crate::hooks::{enqueue_follow_up_job, follow_up_job};
use crate::paging_feed::PagingFeedDeps;
use crate::policy_runs::run_starter::RunStarterRelay;
use crate::record_locks::{LockName, LockTimes, RecordLock};
use crate::rule_entries::changed_in_words;
use crate::state::{DomainError, EpisodeKind};
use chrono::Utc;
use ou_db_pg::job_with_record::JobWithRecord;
use ou_workers::consumers::record_created_follow_up::RECORD_CHANGED_PAGING_JOB;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::PgConnection;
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

/// What of a record changed that decides who is paged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Changed {
    /// Something that on-call rules match on: a run that waits may page right away now.
    Details,
    /// Its severity, its labels or both: an incident's owner and on-call rules run again as well.
    SeverityOrLabels { severity: bool, labels: bool },
    /// Its owners: an alert's on-call rules run again that ask who owns it.
    Owners,
}

/// A change of a record that decides who is paged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RecordChange {
    pub(crate) kind: TriggeredRecordKind,
    pub(crate) project_id: Uuid,
    pub(crate) record_id: Uuid,
    pub(crate) changed: Changed,
}

impl RecordChange {
    /// The job that pages for the change, to be queued with it. `change_id` tells it from the
    /// record's other changes.
    pub(crate) fn job(&self, change_id: Uuid) -> JobWithRecord {
        let key = format!("record-changed-paging:{}:{change_id}", self.record_id);
        JobWithRecord {
            held_for: HELD_FOR,
            ..follow_up_job(RECORD_CHANGED_PAGING_JOB, json!(self), key)
        }
    }

    /// Pages for the change behind its write, on the server that made it, so that its `job` has
    /// nothing left to do. A failure is logged, and the job starts the rest.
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
                    "A change of a record did not start every on-call page it should: a job starts the rest"
                );
                enqueue_follow_up_job(feed.pool, job.clone()).await;
                job.let_go(feed.pool).await
            }
        };
        if let Err(error) = settled {
            tracing::warn!(
                record_id = %self.record_id,
                %error,
                "The job that pages for a change of a record could not be reached: it runs by itself"
            );
        }
    }

    /// Pages for the change what is not paged yet, and hands `run_starter` the runs. A step that
    /// fails keeps no other from its pages; the error says that something is left.
    pub(super) async fn page(
        &self,
        feed: PagingFeedDeps<'_>,
        run_starter: &RunStarterRelay,
    ) -> Result<(), DomainError> {
        let record = (self.project_id, self.record_id);
        if self.changed == Changed::Owners {
            return run_owner_rules(feed, record, run_starter).await;
        }
        let start = |runs| run_starter.start_in_background(runs);
        let (pool, kind) = (feed.pool, self.kind);
        let waiting = reevaluate_waiting_runs_on_record_change_with_feed(
            pool,
            Some(feed),
            kind,
            self.project_id,
            self.record_id,
        );
        let mut done = waiting.await.map(start);
        if let Changed::SeverityOrLabels { severity, labels } = self.changed {
            let held = release_ai_holds_on_record_change(
                pool,
                Some(feed),
                kind,
                self.project_id,
                self.record_id,
                Utc::now(),
            );
            done = held.await.map(start).and(done);
            let what_changed = changed_in_words(severity, labels)
                .filter(|_| kind == TriggeredRecordKind::Incident);
            if let Some(what_changed) = what_changed {
                done = run_incident_rules_again(feed, record, what_changed, run_starter)
                    .await
                    .and(done);
            }
        }
        done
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
    };
    let job = JobWithRecord {
        held_for: Duration::ZERO,
        ..change.job(Uuid::new_v4())
    };
    job.queue_on(conn).await
}
