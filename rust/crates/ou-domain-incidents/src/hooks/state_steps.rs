//! What a state change of an incident, an alert or an episode sets off, until all of it is done
//! (#17757): its on-call runs and pages, the records that follow it, an incident's SLA and
//! monitors, its reminders, and the entry in its feed.
//!
//! The line that the change adds to the record's timeline queues a job in its own write
//! ([`job_of_line`]). The server that wrote the line does all of it at once: it holds the job back
//! as long as that takes, and takes it back at the end. Where a step failed, or the server stopped,
//! the job goes on with the line (`PgService::go_on_with_create`). It does every step once more, and
//! one that is done already finds nothing left to do.

use super::{enqueue_follow_up_job, follow_up_job, moment_of, FormFollowUpStateChangeRelay};
use crate::paging_feed::PagingFeedDeps;
use crate::policy_runs::run_starter::RunStarterRelay;
use crate::record_on_call::{on_earlier_state_change, on_record_state_changed, RecordStateChange};
use chrono::{DateTime, Utc};
use ou_db_pg::job_with_record::JobWithRecord;
use ou_db_pg::{CreateBy, OnCreate, PgRow, StepsLeft};
use ou_model_hooks::record_follow_up::{
    keep_job, CreateToGoOnWith, KeptFollowUp, CREATE_TO_GO_ON_WITH, IS_LAST_TRY,
};
use ou_workers::consumers::record_created_follow_up::RECORD_STATE_CHANGE_STEPS_JOB;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::time::Duration;
use tokio::sync::oneshot;
use uuid::Uuid;

/// How long the server that wrote a state change has to say that it is still at it, before the job
/// goes on.
const HELD_FOR: Duration = Duration::from_secs(30);

/// What the job hands on, which tells it from others that go on with a line.
const IS_BY_ITS_JOB: &str = "isByItsJob";

/// What a person typed with a state change. The change's own answer says what of it could not be
/// saved, so no job keeps it.
const TYPED_WITH_CHANGE: [&str; 3] = ["privateNote", "publicNote", "writtenRootCause"];

/// The job that goes on with what the line `line_id` of `timeline` sets off, which `create_by`
/// writes.
pub(super) fn job_of_line(timeline: &str, line_id: Uuid, create_by: &CreateBy) -> JobWithRecord {
    let mut misc_data_props = create_by.misc_data_props.clone();
    for typed in TYPED_WITH_CHANGE {
        misc_data_props.remove(typed);
    }
    let create = CreateToGoOnWith {
        props: create_by.props.clone(),
        misc_data_props,
        handed_on: json!({ IS_BY_ITS_JOB: true }),
    };
    let mut data = json!({ "timeline": timeline, "lineId": line_id });
    data[CREATE_TO_GO_ON_WITH] = json!(create);
    let key = format!("record-state-change-steps:{line_id}");
    JobWithRecord {
        held_for: HELD_FOR,
        ..follow_up_job(RECORD_STATE_CHANGE_STEPS_JOB, data, key)
    }
}

/// What a line of a state timeline sets off, while it is being done.
#[derive(Debug)]
pub(super) struct StateSteps {
    left: StepsLeft,
    /// When the line was written.
    since: DateTime<Utc>,
    is_by_its_job: bool,
    is_last_try: bool,
    held: Option<HeldJob>,
    followers: Option<FollowersNotice>,
    /// Told at the end whether a step is left.
    whoever_waits: Option<oneshot::Sender<bool>>,
}

/// The line's job, held back.
#[derive(Debug)]
struct HeldJob {
    pool: PgPool,
    job: JobWithRecord,
    kept: KeptFollowUp,
}

impl StateSteps {
    /// Begins with what `line` sets off, which `on_create` wrote, and holds back the job
    /// `timeline`'s lines have when there is one before them. Where that job goes on with the line,
    /// or whoever goes on with one that has none, the answer is told at the end whether a step is
    /// left, for them to try again.
    pub(super) fn begin(
        pool: Option<&PgPool>,
        timeline: &str,
        on_create: &OnCreate,
        line: &PgRow,
        has_line_before: bool,
    ) -> (Self, Option<oneshot::Receiver<bool>>) {
        let handed_on = on_create.resumed.as_ref();
        let is_by_its_job =
            handed_on.and_then(|handed_on| handed_on.get(IS_BY_ITS_JOB)) == Some(&json!(true));
        let line_id = line.get("_id").and_then(Value::as_str);
        let line_id = line_id.and_then(|id| Uuid::parse_str(id).ok());
        let held = match (pool, line_id) {
            (Some(pool), Some(line_id)) if has_line_before && !is_by_its_job => {
                let job = job_of_line(timeline, line_id, &on_create.create_by);
                Some(HeldJob {
                    kept: keep_job(pool, &job),
                    pool: pool.clone(),
                    job,
                })
            }
            _ => None,
        };
        let (whoever_waits, told) = if handed_on.is_some() && held.is_none() {
            let (tells, told) = oneshot::channel();
            (Some(tells), Some(told))
        } else {
            (None, None)
        };
        let steps = Self {
            left: StepsLeft::default(),
            since: line
                .get("createdAt")
                .and_then(moment_of)
                .unwrap_or_else(Utc::now),
            is_by_its_job,
            is_last_try: on_create.create_by.misc_data_props.get(IS_LAST_TRY) == Some(&json!(true)),
            held,
            followers: None,
            whoever_waits,
        };
        (steps, told)
    }

    /// Where a step that failed is noted.
    pub(super) fn left(&self) -> &StepsLeft {
        &self.left
    }

    /// When the state changed, which is when the clocks it starts begin, however late they are
    /// started.
    pub(super) fn since(&self) -> DateTime<Utc> {
        self.since
    }

    /// Whether the job goes on with the line, which another server may have done all of, or some.
    pub(super) fn are_by_its_job(&self) -> bool {
        self.is_by_its_job
    }

    /// When the state changed, for the job: what came after it was not there to follow it.
    pub(super) fn only_up_to(&self) -> Option<DateTime<Utc>> {
        self.is_by_its_job.then_some(self.since)
    }

    /// Has the on-call runs and pages about a record follow its `change`. Where it is in yet
    /// another state since then, and the change is not its current one, only what still stands of
    /// it counts.
    pub(super) async fn page(
        &self,
        feed: PagingFeedDeps<'_>,
        run_starter: &RunStarterRelay,
        change: RecordStateChange,
        is_current: bool,
    ) {
        let followed = if is_current {
            on_record_state_changed(feed.pool, Some(feed), change, self.since).await
        } else {
            on_earlier_state_change(feed.pool, change, self.since).await
        };
        let failure = format!(
            "The on-call runs about {:?} {} could not follow its state",
            change.kind, change.record_id
        );
        if self.left.or_left(followed, false, &failure) {
            run_starter
                .answer_pages(change, self.only_up_to(), &self.left)
                .await;
        }
    }

    /// Has `notice` go out at the end. Nothing notes that it did, so that no job may be left then
    /// which would send it again.
    pub(super) fn tell_last(&mut self, notice: FollowersNotice) {
        self.followers = Some(notice);
    }

    /// Ends the steps: the job goes on at once with what is left, or is taken back.
    pub(super) async fn end(self) {
        let is_left = self.left.are_any();
        let mut goes_on = is_left && !self.is_last_try;
        if let Some(HeldJob { pool, job, kept }) = self.held {
            drop(kept);
            let settled = if is_left {
                // Lines of earlier versions stand without a job.
                enqueue_follow_up_job(&pool, job.clone()).await;
                job.let_go(&pool).await
            } else {
                match job.take_back(&pool).await {
                    Ok(()) => Ok(()),
                    // It may be gone all the same, and only the answer was lost.
                    Err(_) => job.take_back(&pool).await,
                }
            };
            if let Err(error) = settled {
                goes_on = true;
                tracing::warn!(
                    job = %job.idempotency_key,
                    %error,
                    "The job that goes on with a state change could not be reached: it runs by itself"
                );
            }
        }
        if let Some(notice) = self.followers.filter(|_| !goes_on) {
            notice.send().await;
        }
        if let Some(whoever_waits) = self.whoever_waits {
            // Nobody waits any more when their own run was cut.
            let _ = whoever_waits.send(is_left);
        }
    }
}

/// Whether a step is left, once those are at an end that `told` is of, for whoever goes on with their
/// line to try again.
pub(super) async fn is_a_step_left(told: Option<oneshot::Receiver<bool>>) -> bool {
    match told {
        // Nobody says so where their run was cut.
        Some(told) => told.await.unwrap_or(true),
        None => false,
    }
}

/// The emails to whoever follows a public form's request, now that its record is in another state.
#[derive(Debug)]
pub(super) struct FollowersNotice {
    pub(super) relay: FormFollowUpStateChangeRelay,
    pub(super) project_id: String,
    pub(super) table: &'static str,
    pub(super) record_id: String,
    pub(super) state_id: String,
}

impl FollowersNotice {
    async fn send(&self) {
        self.relay
            .notify_state_change(
                &self.project_id,
                self.table,
                &self.record_id,
                &self.state_id,
            )
            .await;
    }
}
