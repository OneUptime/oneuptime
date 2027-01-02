//! What a state change of an incident, an alert or an episode sets off, until all of it is done
//! (#17757): its on-call runs and pages, the records that follow it, an incident's SLA and
//! monitors, its reminders, and the entry in its feed.
//!
//! The line that the change adds to the record's timeline queues a job in its own write
//! ([`job_of_line`]). The server that wrote the line does all of it at once: it holds the job back
//! as long as that takes, and takes it back at the end. Where a step failed, or the server stopped,
//! the job goes on with the line (`PgService::finish_create`). It does every step once more, and one
//! that is done already finds nothing left to do.
//!
//! The lines of records that move along with it, as an episode's members do, have no job of their
//! own. This one keeps them ([`LineAlong`]) until all is done that they set off as well (#18561).

use super::moved_by::MovedBy;
use super::{follow_up_job, moment_of, moved_together, FormFollowUpStateChangeRelay};
use crate::paging_feed::PagingFeedDeps;
use crate::policy_runs::run_starter::RunStarterRelay;
use crate::record_on_call::{
    on_earlier_state_change, on_record_state_changed, tell_runs_ended_before, RecordStateChange,
};
use chrono::{DateTime, Utc};
use ou_db_pg::job_with_record::JobWithRecord;
use ou_db_pg::{CreateBy, OnCreate, PgRow, StepsLeft};
use ou_model_hooks::record_follow_up::{
    keep_job, CreateToGoOnWith, KeptFollowUp, CREATE_TO_GO_ON_WITH, IS_LAST_TRY,
};
use ou_workers::consumers::record_created_follow_up::RECORD_STATE_CHANGE_STEPS_JOB;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::{PgConnection, PgPool};
use std::time::Duration;
use tokio::sync::oneshot;
use uuid::Uuid;

/// How long the server that wrote a state change has to say that it is still at it, before the job
/// goes on.
const HELD_FOR: Duration = Duration::from_secs(30);

/// Where the job says what it hands on.
const HANDED_ON: [&str; 3] = ["data", CREATE_TO_GO_ON_WITH, "handedOn"];

/// What a person typed with a state change. The change's own answer says what of it could not be
/// saved, so no job keeps it.
const TYPED_WITH_CHANGE: [&str; 4] = [
    "privateNote",
    "internalNote",
    "publicNote",
    "writtenRootCause",
];

/// What a job hands on to the steps it goes on with.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct HandedOn {
    /// Whether it is the job of the line, or of the one it moved along with, and not another that
    /// goes on with a line.
    is_by_its_job: bool,
    /// Whether the line is one of those along.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    is_along: bool,
    /// How many records the change takes along, once that is known: its entry says so.
    #[serde(skip_serializing_if = "Option::is_none")]
    members_moved: Option<usize>,
    /// The lines of the records that moved along with it, until all they set off is done.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    along: Vec<LineAlong>,
}

impl HandedOn {
    fn read(handed_on: &Value) -> Self {
        Self::deserialize(handed_on).unwrap_or_else(|error| {
            if !handed_on.is_null() {
                tracing::error!(%error, "what a job hands on to a state change could not be read");
            }
            Self::default()
        })
    }
}

/// What is handed on to a line that moved its record along with another.
pub(super) fn handed_on_to_line_along() -> Value {
    json!(HandedOn {
        is_by_its_job: true,
        is_along: true,
        ..HandedOn::default()
    })
}

/// The line of a record that moved along with another.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct LineAlong {
    pub(super) timeline: String,
    pub(super) line_id: Uuid,
    pub(super) record_id: Uuid,
    /// The state it moved into.
    pub(super) state_id: Uuid,
    /// The incident it is linked to and followed, as long as that one's feed does not count it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) with_incident: Option<Uuid>,
    /// Whether its channels heard of it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) is_told: bool,
}

/// The job that goes on with what the line `line_id` of `timeline` sets off, which `create_by`
/// writes.
pub(super) fn job_of_line(timeline: &str, line_id: Uuid, create_by: &CreateBy) -> JobWithRecord {
    let mut misc_data_props = create_by.misc_data_props.clone();
    for not_kept in TYPED_WITH_CHANGE.into_iter().chain([IS_LAST_TRY]) {
        misc_data_props.remove(not_kept);
    }
    let handed_on = HandedOn {
        is_by_its_job: true,
        ..HandedOn::default()
    };
    let create = CreateToGoOnWith {
        props: create_by.props.clone(),
        misc_data_props,
        handed_on: json!(handed_on),
    };
    let mut data = json!({
        "timeline": timeline,
        "lineId": line_id,
        "projectId": create_by.data.get("projectId"),
    });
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
    /// Who wrote it, whom the lines of the records name that move along with it.
    moved_by: MovedBy,
    handed_on: HandedOn,
    is_last_try: bool,
    /// The line's job. None for a line along, and without a database.
    job: Option<LineJob>,
    followers: Option<FollowersNotice>,
    followers_of_those_along: Vec<FollowersNotice>,
    /// Told at the end whether a step is left.
    whoever_waits: Option<oneshot::Sender<bool>>,
}

/// The job of a line.
#[derive(Debug)]
struct LineJob {
    pool: PgPool,
    job: JobWithRecord,
    /// Holds it back, where it waits for this server.
    kept: Option<KeptFollowUp>,
}

impl LineJob {
    /// Has the job go on with what `handed_on` says, once the transaction that `conn` is in is
    /// committed.
    async fn tell_on(
        &mut self,
        conn: &mut PgConnection,
        handed_on: &HandedOn,
    ) -> Result<(), sqlx::Error> {
        let handed_on = HandedOn {
            is_by_its_job: true,
            ..handed_on.clone()
        };
        self.job.payload["data"][CREATE_TO_GO_ON_WITH]["handedOn"] = json!(handed_on);
        self.job.queue_or_tell_on(conn, &HANDED_ON).await
    }

    /// Lets the job run at once with what is left, `handed_on`, or takes it back when nothing is.
    async fn end(mut self, left: Option<&HandedOn>) -> Result<(), sqlx::Error> {
        self.kept = None;
        match left {
            Some(handed_on) => {
                // Lines of earlier versions stand without a job. The connection is given back
                // before another is asked for.
                let mut conn = self.pool.acquire().await?;
                self.tell_on(&mut conn, handed_on).await?;
                drop(conn);
                self.job.let_go(&self.pool).await
            }
            None => match self.job.take_back(&self.pool).await {
                Ok(()) => Ok(()),
                // It may be gone all the same, and only the answer was lost.
                Err(_) => self.job.take_back(&self.pool).await,
            },
        }
    }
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
        let is_gone_on_with = on_create.resumed.is_some();
        let handed_on = on_create.resumed.as_ref();
        let handed_on = handed_on.map(HandedOn::read).unwrap_or_default();
        let is_held = pool.is_some() && has_line_before && !handed_on.is_by_its_job;
        let line_id = line.get("_id").and_then(Value::as_str);
        let line_id = line_id.and_then(|id| Uuid::parse_str(id).ok());
        let job = match (pool, line_id) {
            (Some(pool), Some(line_id)) if !handed_on.is_along => {
                let job = job_of_line(timeline, line_id, &on_create.create_by);
                Some(LineJob {
                    kept: is_held.then(|| keep_job(pool, &job)),
                    pool: pool.clone(),
                    job,
                })
            }
            _ => None,
        };
        let (whoever_waits, told) = if is_gone_on_with && !is_held {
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
            moved_by: MovedBy::of_line(line),
            handed_on,
            is_last_try: on_create.create_by.misc_data_props.get(IS_LAST_TRY) == Some(&json!(true)),
            job,
            followers: None,
            followers_of_those_along: Vec::new(),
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

    /// Who changed the state.
    pub(super) fn moved_by(&self) -> &MovedBy {
        &self.moved_by
    }

    /// Whether the job goes on with the line, which another server may have done all of, or some.
    pub(super) fn are_by_its_job(&self) -> bool {
        self.handed_on.is_by_its_job
    }

    /// When the state changed, for the job: what came after it was not there to follow it.
    pub(super) fn only_up_to(&self) -> Option<DateTime<Utc>> {
        self.handed_on.is_by_its_job.then_some(self.since)
    }

    /// Whether the line moved its record along with another, whose job goes on with it.
    pub(super) fn are_along(&self) -> bool {
        self.handed_on.is_along
    }

    /// Whether they are done for the last time: nobody tries again what fails now.
    pub(super) fn are_last_try(&self) -> bool {
        self.is_last_try
    }

    /// Says that the change takes `count` records along, unless an earlier try said how many.
    pub(super) fn count_members(&mut self, count: usize) {
        self.handed_on.members_moved.get_or_insert(count);
    }

    /// How many records the change takes along, once that is known.
    pub(super) fn members_moved(&self) -> Option<usize> {
        self.handed_on.members_moved
    }

    /// The lines of the records that moved along, as far as something they set off is not done.
    pub(super) fn along(&self) -> &[LineAlong] {
        &self.handed_on.along
    }

    /// Has the line's job go on with `lines` too, once the transaction that `conn` is in is
    /// committed. A line without a job, as the first of a record is, gets one for them.
    pub(super) async fn take_along_on(
        &mut self,
        conn: &mut PgConnection,
        lines: impl IntoIterator<Item = LineAlong>,
    ) -> Result<(), sqlx::Error> {
        self.handed_on.along.extend(lines);
        let Some(line) = &mut self.job else {
            return Ok(());
        };
        line.tell_on(conn, &self.handed_on).await?;
        if line.kept.is_none() && !self.handed_on.is_by_its_job {
            line.kept = Some(keep_job(&line.pool, &line.job));
        }
        Ok(())
    }

    /// Goes on with the first `count` lines along alone: the others were not written.
    pub(super) fn keep_first_along(&mut self, count: usize) {
        self.handed_on.along.truncate(count);
    }

    /// Goes on with `lines` alone of those along: what the others set off is done. The emails of
    /// `followers` go out at the end.
    pub(super) fn keep_along(&mut self, lines: Vec<LineAlong>, followers: Vec<FollowersNotice>) {
        self.handed_on.along = lines;
        self.followers_of_those_along = followers;
    }

    /// Whether something is left that is tried again.
    pub(super) fn will_go_on(&self) -> bool {
        self.left.are_any() && (self.are_held() || !self.is_last_try)
    }

    /// Whether the line's job waits for this server.
    fn are_held(&self) -> bool {
        self.job.as_ref().is_some_and(|line| line.kept.is_some())
    }

    /// Has the on-call runs and pages about a record follow its `change`. Where it is in yet
    /// another state since then, and the change is not its current one, only what still stands of
    /// it counts. The job tells of the runs that ended before it went on, too.
    pub(super) async fn page(
        &self,
        feed: PagingFeedDeps<'_>,
        run_starter: &RunStarterRelay,
        change: RecordStateChange,
        is_current: bool,
    ) {
        let failure = format!(
            "The on-call runs about {:?} {} could not follow its state",
            change.kind, change.record_id
        );
        if self.handed_on.is_by_its_job {
            let told = tell_runs_ended_before(feed, change, self.since).await;
            self.left.or_left(told, (), &failure);
        }
        let followed = if is_current {
            on_record_state_changed(feed.pool, Some(feed), change, self.since).await
        } else {
            on_earlier_state_change(feed.pool, change, self.since).await
        };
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

    /// Ends the steps: the job goes on at once with what is left, or is taken back. Whether that
    /// could be done; else the job does all of it once more.
    pub(super) async fn end(mut self) -> bool {
        let (is_left, goes_on, is_held) = (self.left.are_any(), self.will_go_on(), self.are_held());
        let is_told_of_rest = goes_on && self.handed_on.is_by_its_job;
        let settled = match self.job.take().filter(|_| is_held || is_told_of_rest) {
            Some(line) => line.end(goes_on.then_some(&self.handed_on)).await,
            None => Ok(()),
        };
        if let Err(error) = &settled {
            tracing::warn!(
                since = %self.since,
                %error,
                "The job that goes on with a state change could not be reached: it runs by itself"
            );
        }
        // Nothing notes that they went out, so none do that the job sends once more.
        if settled.is_ok() {
            for notice in self.followers_of_those_along {
                notice.send().await;
            }
            match self.followers.filter(|_| !goes_on) {
                // They go out once the job that goes on with the line does so no more.
                Some(notice) if self.handed_on.is_along => moved_together::keep_notice(notice),
                Some(notice) => notice.send().await,
                None => {}
            }
        }
        if let Some(whoever_waits) = self.whoever_waits {
            let is_theirs = is_left && !(is_held && settled.is_ok());
            // Nobody waits any more when their own run was cut.
            let _ = whoever_waits.send(is_theirs);
        }
        settled.is_ok()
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
