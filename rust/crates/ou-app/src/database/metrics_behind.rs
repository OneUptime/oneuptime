//! Writes the metrics of incidents, alerts and scheduled maintenance behind the requests that
//! change the records.
//!
//! Before a record's metrics are replaced, ClickHouse is asked which it holds. When a request
//! waited for that, nobody could open or acknowledge an incident for as long as ClickHouse hung,
//! and the first page went out up to a minute late (#17211). So a hook only leaves the record's
//! name here, and a few tasks work its metrics out and write them. What ClickHouse does not take
//! for now is tried again until it does, by another server when this one stops before
//! ([`crate::written_behind`]).
//!
//! The values of a project's measurements are PostgreSQL's, and the record's page shows them:
//! those are kept before the hook returns.

use super::analytics_sink::{MeasuredRecordRef, MetricsError, RecordMetrics};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_ai::analysis_metrics::AnalysisMetrics;
use ou_cache::ValkeyCacheBackend;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::PgService;
use ou_domain_incidents::hooks::{
    IncidentAnalyticsMilestone, MeasuredRecordKind, MeasurementAndAnalyticsSink,
};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;
use tokio::sync::{watch, Notify};
use uuid::Uuid;

/// How many records' metrics are written at once.
const MOST_AT_ONCE: usize = 4;

/// The most that waits to be written. What comes while so much waits is left out.
const MOST_WAITING: usize = 100_000;

/// How long after a failure a task goes on: twice as long after each that follows.
const PAUSE: Duration = Duration::from_secs(1);

/// The longest a task waits before it goes on.
const LONGEST_PAUSE: Duration = Duration::from_secs(30);

/// The longest it waits once the server stops.
const PAUSE_WHILE_STOPPING: Duration = Duration::from_millis(500);

/// How often what PostgreSQL fails is tried. ClickHouse is waited for however long it is away.
const MOST_POSTGRES_TRIES: u32 = 10;

/// Something to write for a record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum What {
    /// All its metrics, as the database has the record by then.
    Refresh,
    /// The severity it was given, and when. The point has an id, so that one written twice
    /// counts once.
    Severity {
        severity_id: Uuid,
        at: DateTime<Utc>,
        point_id: Uuid,
    },
    /// A milestone it reached.
    Milestone {
        milestone: IncidentAnalyticsMilestone,
    },
    /// The first analysis of OneUptime AI, and when it was posted.
    FirstAnalysis { at: DateTime<Utc> },
    /// That it is gone.
    Tombstone,
}

/// The metrics to write for one change of a record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Work {
    record: MeasuredRecordRef,
    what: What,
    #[serde(skip)]
    postgres_tries: u32,
}

#[derive(Debug, Default)]
struct Queue {
    waiting: VecDeque<Work>,
    /// The records a refresh waits for: another would find the same.
    to_refresh: HashSet<MeasuredRecordRef>,
    /// What is being written, by record. No two tasks write the metrics of one record.
    busy: HashMap<MeasuredRecordRef, Work>,
    /// How many tasks run.
    tasks: usize,
    /// Whether another server writes what was left: no task here tries it again.
    is_taken: bool,
}

impl Queue {
    /// Adds `work`. `false` when there is no room for it.
    fn add(&mut self, work: Work) -> bool {
        let is_refresh = work.what == What::Refresh;
        if is_refresh && self.to_refresh.contains(&work.record) {
            return true;
        }
        if self.waiting.len() >= MOST_WAITING {
            return false;
        }
        if is_refresh {
            self.to_refresh.insert(work.record);
        }
        self.waiting.push_back(work);
        true
    }

    /// Takes the first work of a record no task is busy with.
    fn take(&mut self) -> Option<Work> {
        let at = self
            .waiting
            .iter()
            .position(|work| !self.busy.contains_key(&work.record))?;
        let work = self.waiting.remove(at)?;
        if work.what == What::Refresh {
            self.to_refresh.remove(&work.record);
        }
        self.busy.insert(work.record, work);
        Some(work)
    }

    fn len(&self) -> usize {
        self.waiting.len() + self.busy.len()
    }
}

struct Shared {
    metrics: RecordMetrics,
    /// The service the metrics' names are listed through. It holds the hooks, and they this.
    service: OnceLock<Weak<PgService>>,
    queue: Mutex<Queue>,
    /// Told when a task has ended.
    ended: Notify,
    /// Whether the server stops: a task that waits out a failure goes on at once.
    is_finishing: watch::Sender<bool>,
}

/// Writes the metrics of incidents, alerts and scheduled maintenance behind whoever changed the
/// record. Clones share what waits.
#[derive(Clone)]
pub struct MetricsBehind(Arc<Shared>);

impl std::fmt::Debug for MetricsBehind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MetricsBehind")
            .field("waiting", &self.waiting())
            .finish()
    }
}

impl MetricsBehind {
    /// Works the metrics out from the records in `pool` and writes them to `clickhouse`. Their
    /// names are claimed in `valkey`, the server's cache.
    pub fn new(
        pool: PgPool,
        clickhouse: ClickHouseClient,
        valkey: Option<Arc<ValkeyCacheBackend>>,
    ) -> Self {
        Self(Arc::new(Shared {
            metrics: RecordMetrics::new(pool, clickhouse, valkey),
            service: OnceLock::new(),
            queue: Mutex::default(),
            ended: Notify::new(),
            is_finishing: watch::Sender::new(false),
        }))
    }

    /// Hands over the service the metrics' names are listed through, once it is built. Nothing is
    /// written before.
    pub fn set_service(&self, service: &Arc<PgService>) {
        if self.0.service.set(Arc::downgrade(service)).is_err() {
            tracing::debug!("the metrics of records have their service already");
        }
        self.start_tasks();
    }

    /// How many records' metrics are still to be written.
    pub fn waiting(&self) -> usize {
        self.0.queue.lock().len()
    }

    /// Ends once nothing waits: for as long as ClickHouse is away, so the caller gives it a time.
    pub async fn finish(&self) {
        self.0.is_finishing.send_replace(true);
        loop {
            let ended = self.0.ended.notified();
            if self.waiting() == 0 {
                return;
            }
            ended.await;
        }
    }

    /// Takes all that is still to be written, for another server to write
    /// ([`Self::write_left`]). What is being written here is among it: a point written twice
    /// counts once.
    pub(crate) fn take(&self) -> Vec<Work> {
        let mut queue = self.0.queue.lock();
        queue.is_taken = true;
        queue.to_refresh.clear();
        let mut left: Vec<Work> = queue.busy.values().copied().collect();
        left.extend(std::mem::take(&mut queue.waiting));
        left
    }

    /// Writes what another server had left ([`Self::take`]). The error is one that passes, of
    /// ClickHouse or of PostgreSQL: all of it is to be written again then.
    pub(crate) async fn write_left(&self, left: Vec<Work>) -> Result<(), MetricsError> {
        for work in left {
            let Err(error) = self.0.write(work).await else {
                continue;
            };
            if again(work, &error).is_some() {
                return Err(error);
            }
        }
        Ok(())
    }

    fn add(&self, record: MeasuredRecordRef, what: What) {
        let work = Work {
            record,
            what,
            postgres_tries: 0,
        };
        if !self.0.queue.lock().add(work) {
            tracing::error!(
                record = %record.id,
                table = record.kind.table_name(),
                "the metrics of a record are left out: those of {MOST_WAITING} others wait for ClickHouse"
            );
        }
        self.start_tasks();
    }

    /// Starts tasks for what waits, up to [`MOST_AT_ONCE`].
    fn start_tasks(&self) {
        if self.0.service.get().is_none() {
            return;
        }
        let mut queue = self.0.queue.lock();
        let wanted = queue.waiting.len().min(MOST_AT_ONCE);
        while queue.tasks < wanted {
            queue.tasks += 1;
            tokio::spawn(Arc::clone(&self.0).work());
        }
    }
}

impl Shared {
    /// Writes what waits until nothing does that another task is not busy with.
    async fn work(self: Arc<Self>) {
        let mut pause = PAUSE;
        loop {
            let work = {
                let mut queue = self.queue.lock();
                let work = queue.take();
                if work.is_none() {
                    // In the same breath, so that what comes next starts another.
                    queue.tasks -= 1;
                }
                work
            };
            let Some(work) = work else {
                self.ended.notify_waiters();
                return;
            };
            let written = self.write(work).await;
            let again = written.err().and_then(|error| again(work, &error));
            {
                let mut queue = self.queue.lock();
                queue.busy.remove(&work.record);
                if let Some(work) = again.filter(|_| !queue.is_taken) {
                    // Behind the others, so that one record that always fails holds up none.
                    queue.add(work);
                }
            }
            if again.is_none() {
                pause = PAUSE;
                continue;
            }
            self.pause(pause).await;
            pause = pause.saturating_mul(2).min(LONGEST_PAUSE);
        }
    }

    async fn write(&self, work: Work) -> Result<(), MetricsError> {
        let record = work.record;
        // The service is gone when the server is.
        let service = self.service.get().and_then(Weak::upgrade);
        let service = service.as_deref();
        match work.what {
            What::Refresh => {
                let Some(service) = service else {
                    return Ok(());
                };
                self.metrics.refresh(service, record).await
            }
            What::Severity {
                severity_id,
                at,
                point_id,
            } => {
                let change =
                    self.metrics
                        .severity_change(service, record, severity_id, at, point_id);
                change.await
            }
            What::Milestone { milestone } => self.metrics.milestone(record, milestone).await,
            What::FirstAnalysis { at } => self.metrics.first_analysis(service, record, at).await,
            What::Tombstone => self.metrics.tombstone(record).await,
        }
    }

    async fn pause(&self, how_long: Duration) {
        let mut stops = self.is_finishing.subscribe();
        if *stops.borrow_and_update() {
            return tokio::time::sleep(how_long.min(PAUSE_WHILE_STOPPING)).await;
        }
        tokio::select! {
            () = tokio::time::sleep(how_long) => {}
            _ = stops.changed() => {}
        }
    }
}

/// `work`, when it is to be tried again after `error`.
fn again(work: Work, error: &MetricsError) -> Option<Work> {
    let is_postgres = matches!(error, MetricsError::Postgres(_));
    let postgres_tries = work.postgres_tries + u32::from(is_postgres);
    let is_again = error.is_for_now() || (is_postgres && postgres_tries < MOST_POSTGRES_TRIES);
    let record = work.record;
    if is_again {
        tracing::warn!(
            record = %record.id,
            table = record.kind.table_name(),
            %error,
            "the metrics of a record could not be written, and are tried again"
        );
        return Some(Work {
            postgres_tries,
            ..work
        });
    }
    tracing::error!(
        record = %record.id,
        table = record.kind.table_name(),
        %error,
        "the metrics of a record could not be written, and are left out"
    );
    None
}

#[async_trait]
impl MeasurementAndAnalyticsSink for MetricsBehind {
    async fn refresh_measurements_and_metrics(
        &self,
        service: &PgService,
        kind: MeasuredRecordKind,
        project_id: Uuid,
        record_ids: &[Uuid],
    ) {
        self.0
            .metrics
            .keep_values(service, kind, project_id, record_ids)
            .await;
        for &id in record_ids {
            let record = MeasuredRecordRef {
                kind,
                project_id,
                id,
            };
            self.add(record, What::Refresh);
        }
    }

    async fn record_incident_severity_change(
        &self,
        project_id: Uuid,
        incident_id: Uuid,
        new_severity_id: Uuid,
    ) {
        let what = What::Severity {
            severity_id: new_severity_id,
            at: Utc::now(),
            point_id: Uuid::new_v4(),
        };
        self.add(incident(project_id, incident_id), what);
    }

    async fn record_incident_milestone_metric(
        &self,
        project_id: Uuid,
        incident_id: Uuid,
        milestone: IncidentAnalyticsMilestone,
    ) {
        self.add(
            incident(project_id, incident_id),
            What::Milestone { milestone },
        );
    }

    async fn tombstone_deleted_records(
        &self,
        kind: MeasuredRecordKind,
        project_id: Uuid,
        record_ids: &[Uuid],
    ) {
        for &id in record_ids {
            let record = MeasuredRecordRef {
                kind,
                project_id,
                id,
            };
            self.add(record, What::Tombstone);
        }
    }
}

impl AnalysisMetrics for MetricsBehind {
    fn incident_analysed(&self, project_id: Uuid, incident_id: Uuid) {
        let what = What::FirstAnalysis { at: Utc::now() };
        self.add(incident(project_id, incident_id), what);
    }
}

fn incident(project_id: Uuid, id: Uuid) -> MeasuredRecordRef {
    MeasuredRecordRef {
        kind: MeasuredRecordKind::Incident,
        project_id,
        id,
    }
}

#[cfg(test)]
mod tests;
