//! WHICH READS THE POSTGRESQL READ REPLICA SERVES (Node's
//! `Infrastructure/Postgres/ReadReplicaRouting.ts`, #12186, #14692).
//!
//! An install can run a PostgreSQL read replica beside its primary
//! (`DATABASE_READ_REPLICA_HOST`, which the Helm chart sets whenever
//! CloudNativePG runs more than one instance). The API reads from it:
//!
//! - the count of a list, and a count, of any table;
//! - the page of a list, and a record by its id, of the tables that only
//!   grow ([`LISTS_FROM_REPLICA_TABLES`]: timelines, activity feeds, logs),
//!   written by the jobs behind an incident or a message, rarely changed
//!   after, and read page by page;
//!
//! and only where that cannot show anyone less than they have just done:
//!
//! - never right after the reader's own write, nor after a write to the
//!   table in the project by anyone, a job's included: a page open on the
//!   table hears of the change and reads it again at once. For
//!   [`READ_YOUR_WRITES_WINDOW`] those reads are the primary's
//!   ([`ReadReplicaRouter::mark_write`], as each write starts and once it is
//!   done, and [`ReadReplicaRouter::mark_table_write`] as the change is
//!   announced). With Valkey the marks are kept there, so the writes of every
//!   process count, as Node's did; without it, in this process, the one
//!   process of a single-node install;
//! - never from a replica further behind than [`MAX_REPLICA_LAG_MS`], or cut
//!   off from the primary, asked on the very connection that would serve the
//!   read ([`ReplicaReads::connection`]);
//! - never when those marks cannot be read or written (Valkey unreachable or
//!   slow): every such read is the primary's for a window.
//!
//! A write's marks last at least half the window after it is done, and a
//! replica that serves is at most [`MAX_REPLICA_LAG_MS`] behind, so the
//! replica has every write whose marks are gone. A record read by its id that
//! the replica does not have is read again from the primary before the API
//! says it is not there (`PgService::find_one_by_id`).
//!
//! A read the replica could not answer - it is unreachable, it is shutting
//! down, or it cancelled the read for what it was replaying - is the
//! primary's. Without a read replica none of this runs: no mark is written or
//! read, and no read moves.

use crate::metrics::pool_snapshot;
use crate::props::InteractionProps;
use crate::query_timeout::{is_query_read_timeout, CancelOnTimeoutPool, PgConnFuture};
use crate::service::{PgRow, RealtimeEvent, RealtimeEventEmitter, RealtimeWriteDecision};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_cache::{CacheBackend, CacheError};
use ou_runtime::app_metrics::database::{
    self as db_metrics, DbPoolRole, PostgresPoolSnapshot, ReadReplicaOutcome,
};
use ou_schema_ir::PgTableDescriptor;
use parking_lot::Mutex;
use sqlx::pool::PoolConnection;
use sqlx::{PgPool, Postgres};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long a write keeps its writer's reads, and the reads of its table in
/// its project, on the primary (`READ_YOUR_WRITES_WINDOW_IN_MS`): several
/// times [`MAX_REPLICA_LAG_MS`], as a replica allowed to serve has what was
/// written longer ago than that.
pub const READ_YOUR_WRITES_WINDOW: Duration = Duration::from_millis(5_000);

/// How far behind the primary a replica may be and still serve a read
/// (`MAX_LAG_IN_MS`).
pub const MAX_REPLICA_LAG_MS: i64 = 1_000;

/// How long a mark may take to write or read before the read is the
/// primary's, and the write goes on without it (`MARK_TIMEOUT_IN_MS`).
pub const MARK_TIMEOUT: Duration = Duration::from_millis(100);

/// The marks this process remembers having written, before it forgets the
/// oldest (`MAX_REMEMBERED_MARKS`); and the marks of a process without
/// Valkey, before it drops the ones whose window is up.
const MAX_REMEMBERED_MARKS: usize = 10_000;

/// How long a replica that could not be reached is left alone before a read
/// tries it again: each try waits up to `DATABASE_CONNECTION_TIMEOUT_MS`, and
/// a reader waits with it. Meanwhile the primary serves the reads, each
/// counted as a fallback, as each was one in Node, which tried every time.
pub const REPLICA_RETRY_AFTER: Duration = Duration::from_secs(10);

/// The tables whose pages and records - not only their counts - the replica
/// serves (`LISTS_FROM_REPLICA`): those that only grow. A row is written
/// once, by the job that moved an incident on or sent a message, and at most
/// has its outcome written later (a message delivered); its readers read them
/// page by page. Not the calendar feeds, the threat and blocklist feeds or
/// anything else named a feed or a log that people edit.
pub const LISTS_FROM_REPLICA_TABLES: &[&str] = &[
    // What happened to a record, state by state.
    "IncidentStateTimeline",
    "AlertStateTimeline",
    "ScheduledMaintenanceStateTimeline",
    "MonitorStatusTimeline",
    "IncidentEpisodeStateTimeline",
    "AlertEpisodeStateTimeline",
    "NetworkSiteStatusTimeline",
    "OnCallDutyPolicyExecutionLogTimeline",
    "UserOnCallLogTimeline",
    // Activity feeds.
    "IncidentFeed",
    "AlertFeed",
    "ScheduledMaintenanceFeed",
    "MonitorFeed",
    "IncidentEpisodeFeed",
    "AlertEpisodeFeed",
    "OnCallDutyPolicyFeed",
    "ServiceFeed",
    "ServiceLevelObjectiveFeed",
    "SecurityCaseFeed",
    "DataSecurityIssueFeed",
    "DataAssetFeed",
    "DataStoreFeed",
    "DatabaseServerFeed",
    "HostFeed",
    "DockerHostFeed",
    "DockerSwarmClusterFeed",
    "PodmanHostFeed",
    "KubernetesClusterFeed",
    "CephClusterFeed",
    "StorageArrayFeed",
    "ProxmoxClusterFeed",
    "VMwareVCenterFeed",
    "XcpNgPoolFeed",
    "OpenStackCloudFeed",
    "CloudAccountFeed",
    "CloudResourceFeed",
    // What was sent, to whom, and how it went; what ran.
    "SmsLog",
    "EmailLog",
    "CallLog",
    "PushNotificationLog",
    "WhatsAppLog",
    "TelegramLog",
    "WebhookLog",
    "IncomingCallLog",
    "WorkspaceNotificationLog",
    "UserOnCallLog",
    "OnCallDutyPolicyExecutionLog",
    "WorkflowLog",
    "LlmLog",
    "ProjectSCIMLog",
    "StatusPageSCIMLog",
    "AIRunEvent",
];

/// How far the replica a connection reached is behind the primary, in
/// milliseconds (`LAG_QUERY`):
///
/// - none if it is no standby (the primary, or a standby promoted);
/// - not known (NULL) if it streams from no primary: cut off, it would say
///   it had replayed all it received, however long ago;
/// - none if it has replayed all it received;
/// - else the age of the last transaction it replayed (NULL if none since it
///   started).
///
/// Every role may ask: `pg_stat_wal_receiver` shows any role that a WAL
/// receiver runs, and only `pg_read_all_stats` its details.
pub const LAG_QUERY: &str = "SELECT CASE \
    WHEN NOT pg_is_in_recovery() THEN 0::bigint \
    WHEN NOT EXISTS (SELECT 1 FROM pg_stat_wal_receiver) THEN NULL \
    WHEN pg_last_wal_receive_lsn() = pg_last_wal_replay_lsn() THEN 0::bigint \
    ELSE GREATEST(0, FLOOR(EXTRACT(EPOCH FROM (clock_timestamp() - pg_last_xact_replay_timestamp())) * 1000))::bigint \
    END";

/// Where a read the replica could serve went, and why.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    /// The replica served it.
    Replica,
    /// The primary did: its reader, or someone in its table, wrote in the window.
    RecentWrite,
    /// The primary did: the replica is too far behind, or could not say.
    ReplicaBehind,
    /// The primary did: the marks could not be asked.
    MarksUnavailable,
}

/// The API's reads the replica could serve since this process started: how
/// many it served, and how many the primary did instead and why
/// (`ReadReplicaRoutingStats`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReadReplicaRouting {
    /// Reads the replica served.
    pub served_by_replica: u64,
    /// Reads kept on the primary by a write in the window.
    pub kept_on_primary_for_writes: u64,
    /// Reads kept on the primary by a replica too far behind, or that could
    /// not say.
    pub kept_on_primary_for_lag: u64,
    /// Reads kept on the primary because the marks could not be asked.
    pub kept_on_primary_for_marks: u64,
}

/// The reads the primary served because the replica failed them
/// (`PostgresReadReplicaFallbackStats`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReadReplicaFallbacks {
    /// How many since this process started.
    pub count: u64,
    /// Why the last one was.
    pub last_error: Option<String>,
    /// When the last one was.
    pub last_at: Option<DateTime<Utc>>,
}

/// What became of the reads the replica could serve, since this process
/// started: shared by the router, which keeps some on the primary, and the
/// executor, which has the replica serve the others.
#[derive(Debug, Default)]
pub struct ReadReplicaStats {
    served: AtomicU64,
    for_writes: AtomicU64,
    for_lag: AtomicU64,
    for_marks: AtomicU64,
    fallbacks: Mutex<ReadReplicaFallbacks>,
}

impl ReadReplicaStats {
    fn count(&self, outcome: Outcome) {
        let (counter, metric_outcome) = match outcome {
            Outcome::Replica => (&self.served, ReadReplicaOutcome::Replica),
            Outcome::RecentWrite => (&self.for_writes, ReadReplicaOutcome::PrimaryRecentWrite),
            Outcome::ReplicaBehind => (&self.for_lag, ReadReplicaOutcome::PrimaryReplicaBehind),
            Outcome::MarksUnavailable => {
                (&self.for_marks, ReadReplicaOutcome::PrimaryMarksUnavailable)
            }
        };
        counter.fetch_add(1, Ordering::Relaxed);
        db_metrics::record_read_replica_read(metric_outcome);
    }

    /// A read the primary served because the replica failed it, for `error`,
    /// or, without one, because the replica failed one a moment ago.
    fn fell_back(&self, error: Option<&str>) {
        let mut fallbacks = self.fallbacks.lock();
        fallbacks.count = fallbacks.count.saturating_add(1);
        if let Some(error) = error {
            fallbacks.last_error = Some(error.to_string());
        }
        fallbacks.last_at = Some(Utc::now());
    }

    /// Where the reads went.
    pub fn routing(&self) -> ReadReplicaRouting {
        ReadReplicaRouting {
            served_by_replica: self.served.load(Ordering::Relaxed),
            kept_on_primary_for_writes: self.for_writes.load(Ordering::Relaxed),
            kept_on_primary_for_lag: self.for_lag.load(Ordering::Relaxed),
            kept_on_primary_for_marks: self.for_marks.load(Ordering::Relaxed),
        }
    }

    /// The reads the replica failed.
    pub fn fallbacks(&self) -> ReadReplicaFallbacks {
        self.fallbacks.lock().clone()
    }
}

/// The marks of a process that has no Valkey to share them in: the one
/// process of a single-node install, so every write it marks is all there
/// is. Each is kept until its window is up, and the ones whose window is up
/// are dropped as the marks grow, so a mark is never turned away for want of
/// room (as a cache with a fixed size could).
#[derive(Debug, Default)]
struct InProcessMarks {
    until: Mutex<HashMap<String, Instant>>,
}

#[async_trait]
impl CacheBackend for InProcessMarks {
    async fn get(&self, key: &str) -> Result<Option<String>, CacheError> {
        let now = Instant::now();
        let mut until = self.until.lock();
        match until.get(key) {
            Some(at) if now < *at => Ok(Some("1".to_string())),
            Some(_) => {
                until.remove(key);
                Ok(None)
            }
            None => Ok(None),
        }
    }

    async fn set(&self, key: &str, value: String, ttl: Duration) -> Result<(), CacheError> {
        let _ = value;
        let now = Instant::now();
        let mut until = self.until.lock();
        if until.len() >= MAX_REMEMBERED_MARKS {
            until.retain(|_, at| now < *at);
        }
        until.insert(key.to_string(), now + ttl);
        Ok(())
    }

    async fn delete(&self, key: &str) -> Result<(), CacheError> {
        self.until.lock().remove(key);
        Ok(())
    }
}

/// Keeps on the primary the reads that could miss a write just made, by the
/// marks each write leaves (see the module).
pub struct ReadReplicaRouter {
    has_replica: bool,
    /// Where the marks are: Valkey's, or this process's own.
    marks: Arc<dyn CacheBackend>,
    /// Whether the marks are shared with every other process (Valkey).
    marks_are_shared: bool,
    window: Duration,
    /// The marks this process wrote, and when, so as not to write them again.
    marked: Mutex<HashMap<String, Instant>>,
    /// Until when this process neither reads nor writes marks, and its reads
    /// are the primary's: set when one could not be read or written.
    marks_unavailable_until: Mutex<Option<Instant>>,
    stats: Arc<ReadReplicaStats>,
}

impl std::fmt::Debug for ReadReplicaRouter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReadReplicaRouter")
            .field("has_replica", &self.has_replica)
            .field("marks_are_shared", &self.marks_are_shared)
            .field("window", &self.window)
            .field("stats", &self.stats)
            .finish_non_exhaustive()
    }
}

impl Default for ReadReplicaRouter {
    fn default() -> Self {
        Self::new(false)
    }
}

/// The key of the mark of a writer (`getActorMarkKey`).
fn actor_mark_key(actor: &str) -> String {
    format!("read-replica:wrote:actor:{actor}")
}

/// The key of the mark of a write to `table` in the project `tenant`
/// (`getTableMarkKey`).
fn table_mark_key(tenant: &str, table: &str) -> String {
    format!("read-replica:wrote:table:{tenant}:{table}")
}

impl ReadReplicaRouter {
    /// A router of an install with a read replica, or without one, its marks
    /// in this process.
    pub fn new(has_replica: bool) -> Self {
        Self {
            has_replica,
            marks: Arc::new(InProcessMarks::default()),
            marks_are_shared: false,
            window: READ_YOUR_WRITES_WINDOW,
            marked: Mutex::new(HashMap::new()),
            marks_unavailable_until: Mutex::new(None),
            stats: Arc::new(ReadReplicaStats::default()),
        }
    }

    /// The same, its marks in `marks`: Valkey, so that a write of any process
    /// counts for the reads of every other, as Node's marks did.
    pub fn with_marks(mut self, marks: Arc<dyn CacheBackend>) -> Self {
        self.marks = marks;
        self.marks_are_shared = true;
        self
    }

    /// The same, a write keeping reads on the primary for `window`.
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_window(mut self, window: Duration) -> Self {
        self.window = window;
        self
    }

    /// The same, counting what becomes of reads in `stats`, which the
    /// executor's [`ReplicaReads`] count in too.
    pub fn with_stats(mut self, stats: Arc<ReadReplicaStats>) -> Self {
        self.stats = stats;
        self
    }

    /// Whether there is a read replica.
    pub fn has_replica(&self) -> bool {
        self.has_replica
    }

    /// What became of the reads the replica could serve.
    pub fn stats(&self) -> &Arc<ReadReplicaStats> {
        &self.stats
    }

    /// Whether the replica serves the pages and records of the table too, not
    /// only its counts (`readsListsFromReplica`).
    pub fn reads_lists_from_replica(table_name: &str) -> bool {
        LISTS_FROM_REPLICA_TABLES.contains(&table_name)
    }

    /// Whether a read of the API's - one project's, by someone - may be the
    /// replica's (`mayReadFromReplica`): there is one, and neither the reader
    /// nor anyone writing to the table in the project wrote in the window. A
    /// read across projects, by no one, or that cannot ask is the primary's.
    pub async fn may_read_from_replica(&self, props: &InteractionProps, table_name: &str) -> bool {
        if !self.has_replica || props.is_multi_tenant_request {
            return false;
        }
        let (Some(tenant), Some(actor)) = (props.normalized_tenant_id(), props.writer_key()) else {
            return false;
        };
        if self.are_marks_unavailable() {
            self.stats.count(Outcome::MarksUnavailable);
            return false;
        }
        let (actor, table) = (actor_mark_key(&actor), table_mark_key(&tenant, table_name));
        let asked = tokio::time::timeout(MARK_TIMEOUT, async {
            tokio::try_join!(self.marks.get(&actor), self.marks.get(&table))
        });
        match asked.await {
            Ok(Ok((None, None))) => true,
            Ok(Ok(_)) => {
                self.stats.count(Outcome::RecentWrite);
                false
            }
            Ok(Err(error)) => self.without_marks("read", &error.to_string()),
            Err(_) => self.without_marks("read", "it did not answer in time"),
        }
    }

    /// Marks a write (`markWrite`): its writer's reads, and the reads of the
    /// table in the caller's project and in each of `record_tenants` (the
    /// projects of the rows it writes), are the primary's for the window.
    /// Called as the write starts and once it is done. Nothing without a read
    /// replica. Never fails the write: a mark it cannot write keeps this
    /// process's reads on the primary instead.
    pub async fn mark_write(
        &self,
        props: &InteractionProps,
        table_name: &str,
        record_tenants: &[String],
    ) {
        if !self.has_replica {
            return;
        }
        let mut keys: Vec<String> = Vec::with_capacity(2 + record_tenants.len());
        keys.extend(props.writer_key().map(|actor| actor_mark_key(&actor)));
        let tenants = props
            .normalized_tenant_id()
            .into_iter()
            .chain(record_tenants.iter().map(|t| t.trim().to_ascii_lowercase()));
        for tenant in tenants.filter(|tenant| !tenant.is_empty()) {
            let key = table_mark_key(&tenant, table_name);
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
        self.write_marks(keys).await;
    }

    /// Marks a write to the table in the project as its change is announced
    /// (`markTableWrite`): a page open on it reads it again at once, from the
    /// primary. Nothing without a read replica.
    pub async fn mark_table_write(&self, tenant_id: &str, table_name: &str) {
        let tenant = tenant_id.trim().to_ascii_lowercase();
        if !self.has_replica || tenant.is_empty() {
            return;
        }
        self.write_marks(vec![table_mark_key(&tenant, table_name)])
            .await;
    }

    /// Writes the marks, each with the window as its time to live, but one
    /// this process wrote in the last half window, which is still there for
    /// at least half a window more.
    async fn write_marks(&self, keys: Vec<String>) {
        let now = Instant::now();
        let is_due = |at: &Instant| now.saturating_duration_since(*at) >= self.window / 2;
        let due: Vec<String> = {
            let marked = self.marked.lock();
            keys.into_iter()
                .filter(|key| marked.get(key).is_none_or(is_due))
                .collect()
        };
        // This process's reads are the primary's while marks cannot be written.
        if due.is_empty() || self.are_marks_unavailable() {
            return;
        }
        let written = tokio::time::timeout(MARK_TIMEOUT, async {
            for key in &due {
                self.marks.set(key, "1".to_string(), self.window).await?;
            }
            Ok::<(), CacheError>(())
        });
        match written.await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                self.set_marks_unavailable("write", &error.to_string());
                return;
            }
            Err(_) => {
                self.set_marks_unavailable("write", "it did not answer in time");
                return;
            }
        }
        let mut marked = self.marked.lock();
        if marked.len() >= MAX_REMEMBERED_MARKS {
            marked.retain(|_, at| !is_due(at));
            if marked.len() >= MAX_REMEMBERED_MARKS {
                marked.clear();
            }
        }
        marked.extend(due.into_iter().map(|key| (key, now)));
    }

    fn are_marks_unavailable(&self) -> bool {
        self.marks_unavailable_until
            .lock()
            .is_some_and(|until| Instant::now() < until)
    }

    /// The answer of a read whose marks could not be asked: the primary's.
    fn without_marks(&self, action: &str, error: &str) -> bool {
        self.set_marks_unavailable(action, error);
        self.stats.count(Outcome::MarksUnavailable);
        false
    }

    fn set_marks_unavailable(&self, action: &str, error: &str) {
        *self.marks_unavailable_until.lock() = Some(Instant::now() + self.window);
        tracing::warn!(
            "Could not {action} the marks of recent writes in Valkey; this process reads from PostgreSQL's primary for the next {} ms: {error}",
            self.window.as_millis()
        );
    }
}

/// Tells open pages of a change as `inner` does, having first marked the
/// table in the change's project (`markTableWrite`): a page that hears of it
/// reads the table again, from the primary. For the changes that are written
/// round [`crate::PgService`] and told by whoever wrote them (a monitor's
/// status, a code fix's progress); the service marks its own.
pub struct MarkingRealtimeEmitter {
    inner: Arc<dyn RealtimeEventEmitter>,
    router: Arc<ReadReplicaRouter>,
}

impl std::fmt::Debug for MarkingRealtimeEmitter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MarkingRealtimeEmitter")
            .field("router", &self.router)
            .finish_non_exhaustive()
    }
}

impl MarkingRealtimeEmitter {
    /// `inner`, marking the changes it tells for `router`; `inner` itself
    /// without a read replica, as nothing is marked then.
    pub fn wrap(
        inner: Arc<dyn RealtimeEventEmitter>,
        router: Arc<ReadReplicaRouter>,
    ) -> Arc<dyn RealtimeEventEmitter> {
        if !router.has_replica() {
            return inner;
        }
        Arc::new(Self { inner, router })
    }

    async fn mark(&self, event: &RealtimeEvent) {
        if let Some(tenant) = event.tenant_id.as_deref() {
            self.router
                .mark_table_write(tenant, &event.table_name)
                .await;
        }
    }
}

#[async_trait]
impl RealtimeEventEmitter for MarkingRealtimeEmitter {
    async fn emit_realtime(&self, event: RealtimeEvent) {
        self.mark(&event).await;
        self.inner.emit_realtime(event).await;
    }

    async fn decide_before_delete(
        &self,
        table: &'static PgTableDescriptor,
        rows: &[PgRow],
        props: &InteractionProps,
    ) -> Option<RealtimeWriteDecision> {
        self.inner.decide_before_delete(table, rows, props).await
    }

    async fn emit_realtime_delete(
        &self,
        event: RealtimeEvent,
        decision: Option<RealtimeWriteDecision>,
    ) {
        self.mark(&event).await;
        self.inner.emit_realtime_delete(event, decision).await;
    }

    async fn decide_before_update(
        &self,
        table: &'static PgTableDescriptor,
        ids_by_tenant: &[(String, Vec<String>)],
        written: &[String],
    ) -> Option<RealtimeWriteDecision> {
        self.inner
            .decide_before_update(table, ids_by_tenant, written)
            .await
    }

    async fn emit_realtime_update(
        &self,
        event: RealtimeEvent,
        decision: Option<RealtimeWriteDecision>,
    ) {
        self.mark(&event).await;
        self.inner.emit_realtime_update(event, decision).await;
    }
}

/// The read replica's pool, and which reads it serves: only those of a
/// replica that answers and is close enough behind the primary.
#[derive(Debug, Clone)]
pub struct ReplicaReads {
    pool: PgPool,
    timed: CancelOnTimeoutPool,
    stats: Arc<ReadReplicaStats>,
    left_alone_until: Arc<Mutex<Option<Instant>>>,
}

impl ReplicaReads {
    /// Reads from the replica `pool` connects to, counted in `stats`.
    pub fn new(pool: PgPool, stats: Arc<ReadReplicaStats>) -> Self {
        Self {
            timed: CancelOnTimeoutPool::from_process_default(pool.clone()),
            pool,
            stats,
            left_alone_until: Arc::new(Mutex::new(None)),
        }
    }

    /// Overrides the client-side per-statement query timeout for replica reads.
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_query_timeout(mut self, timeout: Option<Duration>) -> Self {
        self.timed = self.timed.with_query_timeout(timeout);
        self
    }

    /// The replica's pool.
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// Live connection counts (`used`, `idle`, `pending`) for the replica pool.
    pub fn pool_snapshot(&self) -> PostgresPoolSnapshot {
        pool_snapshot(&self.pool, DbPoolRole::Replica)
    }

    /// Runs a read on the replica when it answers and is caught up (asked on the
    /// same connection, both bounded by `DATABASE_QUERY_TIMEOUT_MS`), returning
    /// `Ok(Some(value))` when the replica served it, `Ok(None)` when the primary
    /// should serve it instead, or `Err(error)` for a query-level error.
    pub async fn run_read<T, F>(&self, op: F) -> Result<Option<T>, sqlx::Error>
    where
        F: for<'c> FnOnce(&'c mut sqlx::PgConnection) -> PgConnFuture<'c, T>,
    {
        let is_left_alone = self
            .left_alone_until
            .lock()
            .is_some_and(|until| Instant::now() < until);
        if is_left_alone {
            self.stats.fell_back(None);
            return Ok(None);
        }
        let mut checked = match self.timed.checkout().await {
            Ok(checked) => checked,
            Err(error) if is_replica_failure(&error) => {
                self.fell_back(&error);
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        let lag = sqlx::query_scalar::<_, Option<i64>>(LAG_QUERY)
            .fetch_one(checked.connection_mut())
            .await;
        let is_out_of_time = checked.is_given_up();
        let is_close = matches!(lag, Ok(Some(lag_ms)) if lag_ms <= MAX_REPLICA_LAG_MS);
        if is_out_of_time || !is_close {
            self.timed.give_back(checked, &lag);
            match lag {
                Err(error) if is_out_of_time || is_replica_failure(&error) => {
                    self.fell_back(&error);
                }
                Err(error) => {
                    tracing::debug!(%error, "Could not ask the read replica how far behind it is; reading from the primary.");
                    self.stats.count(Outcome::ReplicaBehind);
                }
                Ok(_) => self.stats.count(Outcome::ReplicaBehind),
            }
            return Ok(None);
        }
        let read = op(checked.connection_mut()).await;
        self.timed.give_back(checked, &read);
        self.settle(read)
    }

    /// What became of the reads the replica could serve.
    pub fn stats(&self) -> &Arc<ReadReplicaStats> {
        &self.stats
    }

    /// Whether the replica answers (`checkReadReplicaStatus`): asked even
    /// while reads leave it alone.
    pub async fn ping(&self) -> Result<(), sqlx::Error> {
        sqlx::query_scalar::<_, i32>("SELECT 1")
            .fetch_one(&self.pool)
            .await
            .map(|_| ())
    }

    /// A connection to the replica that may serve a read now: none when the
    /// replica it reached is too far behind the primary or cannot say
    /// (`isCaughtUp`), when it cannot be reached, or could not in the last
    /// [`REPLICA_RETRY_AFTER`].
    pub async fn connection(&self) -> Option<PoolConnection<Postgres>> {
        let is_left_alone = self
            .left_alone_until
            .lock()
            .is_some_and(|until| Instant::now() < until);
        if is_left_alone {
            self.stats.fell_back(None);
            return None;
        }
        let mut connection = match self.pool.acquire().await {
            Ok(connection) => connection,
            Err(error) => {
                self.fell_back(&error);
                return None;
            }
        };
        let lag = sqlx::query_scalar::<_, Option<i64>>(LAG_QUERY)
            .fetch_one(&mut *connection)
            .await;
        match lag {
            Ok(Some(lag_ms)) if lag_ms <= MAX_REPLICA_LAG_MS => Some(connection),
            Ok(_) => {
                self.stats.count(Outcome::ReplicaBehind);
                None
            }
            Err(error) if is_replica_failure(&error) => {
                self.fell_back(&error);
                None
            }
            Err(error) => {
                tracing::debug!(%error, "Could not ask the read replica how far behind it is; reading from the primary.");
                self.stats.count(Outcome::ReplicaBehind);
                None
            }
        }
    }

    /// What a read on such a connection came to: its answer; none when the
    /// replica failed it, for the primary to serve; or the read's own error,
    /// which the primary would meet too.
    pub fn settle<T>(&self, read: Result<T, sqlx::Error>) -> Result<Option<T>, sqlx::Error> {
        match read {
            Ok(answer) => {
                self.stats.count(Outcome::Replica);
                Ok(Some(answer))
            }
            Err(error) if is_replica_failure(&error) => {
                self.fell_back(&error);
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    /// Counts a read the replica failed, and leaves it alone for a while
    /// unless it only cancelled the read for what it was replaying.
    fn fell_back(&self, error: &sqlx::Error) {
        let reason = error.to_string();
        self.stats.fell_back(Some(&reason));
        if is_recovery_conflict(error) {
            tracing::debug!(error = %reason, "PostgreSQL's read replica cancelled a read for what it was replaying; the primary serves it.");
            return;
        }
        *self.left_alone_until.lock() = Some(Instant::now() + REPLICA_RETRY_AFTER);
        tracing::warn!(
            error = %reason,
            "PostgreSQL's read replica (DATABASE_READ_REPLICA_HOST) could not serve a read; the primary serves the reads for the next {} s.",
            REPLICA_RETRY_AFTER.as_secs()
        );
    }
}

/// Whether the replica cancelled a read because it stood in the way of what
/// the replica was replaying: the next read may well be served.
fn is_recovery_conflict(error: &sqlx::Error) -> bool {
    error.as_database_error().is_some_and(|error| {
        error.code().as_deref() == Some("40001")
            || error.message().contains("conflict with recovery")
    })
}

/// Whether `error` is the replica's and not the read's
/// (`isReadReplicaFailoverError`): it cannot be reached, dropped the
/// connection, is starting or shutting down, or cancelled the read for what
/// it was replaying. The primary can then serve the read; any other error -
/// bad SQL, a statement out of its time - it would meet too.
pub fn is_replica_failure(error: &sqlx::Error) -> bool {
    if is_query_read_timeout(error) {
        return false;
    }
    match error {
        sqlx::Error::Io(_)
        | sqlx::Error::Tls(_)
        | sqlx::Error::Protocol(_)
        | sqlx::Error::PoolTimedOut
        | sqlx::Error::PoolClosed
        | sqlx::Error::WorkerCrashed => true,
        sqlx::Error::Database(database) => {
            let code = database.code();
            // serialization_failure (a conflict with recovery), admin_shutdown,
            // crash_shutdown, cannot_connect_now, and the connection exceptions.
            code.as_deref().is_some_and(|code| {
                matches!(code, "40001" | "57P01" | "57P02" | "57P03") || code.starts_with("08")
            }) || is_recovery_conflict(error)
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    impl ReadReplicaRouter {
        /// Whether the marks are shared with every other process (in Valkey).
        fn marks_are_shared(&self) -> bool {
            self.marks_are_shared
        }
    }

    const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
    const OTHER_PROJECT: &str = "22222222-2222-4222-8222-222222222222";
    const READER: &str = "33333333-3333-4333-8333-333333333333";
    const WRITER: &str = "44444444-4444-4444-8444-444444444444";

    fn user(id: &str, project: &str) -> InteractionProps {
        InteractionProps::for_user(id, Some(project))
    }

    /// A shared store of marks that keeps them until it is told to fail, or to hang.
    struct Marks {
        kept: InProcessMarks,
        fails: AtomicBool,
        hangs: AtomicBool,
        writes: AtomicU64,
    }

    impl Marks {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                kept: InProcessMarks::default(),
                fails: AtomicBool::new(false),
                hangs: AtomicBool::new(false),
                writes: AtomicU64::new(0),
            })
        }

        async fn answer(&self) -> Result<(), CacheError> {
            if self.hangs.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
            if self.fails.load(Ordering::SeqCst) {
                return Err(CacheError::Backend("connection refused".to_string()));
            }
            Ok(())
        }
    }

    #[async_trait]
    impl CacheBackend for Marks {
        async fn get(&self, key: &str) -> Result<Option<String>, CacheError> {
            self.answer().await?;
            self.kept.get(key).await
        }
        async fn set(&self, key: &str, value: String, ttl: Duration) -> Result<(), CacheError> {
            self.answer().await?;
            self.writes.fetch_add(1, Ordering::SeqCst);
            self.kept.set(key, value, ttl).await
        }
        async fn delete(&self, key: &str) -> Result<(), CacheError> {
            self.kept.delete(key).await
        }
    }

    #[test]
    fn every_table_read_from_the_replica_is_a_table() {
        for table in LISTS_FROM_REPLICA_TABLES {
            assert!(crate::find_table(table).is_some(), "{table}");
        }
        // Node's 52.
        assert_eq!(LISTS_FROM_REPLICA_TABLES.len(), 52);
        assert!(ReadReplicaRouter::reads_lists_from_replica("IncidentFeed"));
        assert!(ReadReplicaRouter::reads_lists_from_replica("AIRunEvent"));
        // A table people edit, and a feed people edit.
        assert!(!ReadReplicaRouter::reads_lists_from_replica("Incident"));
        assert!(!ReadReplicaRouter::reads_lists_from_replica("CalendarFeed"));
    }

    #[tokio::test]
    async fn a_read_is_the_replicas_unless_someone_wrote_what_it_reads() {
        let router = ReadReplicaRouter::new(true);
        let reader = user(READER, PROJECT);
        assert!(router.may_read_from_replica(&reader, "Incident").await);

        // Someone else's write to the table, in the reader's project.
        router
            .mark_write(&user(WRITER, PROJECT), "Incident", &[])
            .await;
        assert!(!router.may_read_from_replica(&reader, "Incident").await);
        assert!(router.may_read_from_replica(&reader, "Alert").await);
        // Another project's table is another table.
        let elsewhere = user(READER, OTHER_PROJECT);
        assert!(router.may_read_from_replica(&elsewhere, "Incident").await);
        // The writer reads nothing from the replica, in any table or project.
        for (props, table) in [
            (user(WRITER, PROJECT), "Alert"),
            (user(WRITER, OTHER_PROJECT), "Monitor"),
        ] {
            assert!(!router.may_read_from_replica(&props, table).await);
        }
        assert_eq!(
            router.stats().routing(),
            ReadReplicaRouting {
                kept_on_primary_for_writes: 3,
                ..ReadReplicaRouting::default()
            }
        );
    }

    #[tokio::test]
    async fn a_jobs_write_marks_the_projects_of_its_rows_and_its_announcement_does_too() {
        let router = ReadReplicaRouter::new(true);
        let reader = user(READER, PROJECT);
        // A job writes as root, in no project of its own: its rows' projects
        // are marked, written as they are.
        let root = InteractionProps::root();
        router
            .mark_write(
                &root,
                "IncidentFeed",
                &[PROJECT.to_ascii_uppercase(), String::new()],
            )
            .await;
        assert!(!router.may_read_from_replica(&reader, "IncidentFeed").await);
        assert!(router.may_read_from_replica(&reader, "AlertFeed").await);
        router.mark_table_write(PROJECT, "AlertFeed").await;
        assert!(!router.may_read_from_replica(&reader, "AlertFeed").await);
        // Another project's rows were not written.
        let elsewhere = user(READER, OTHER_PROJECT);
        assert!(
            router
                .may_read_from_replica(&elsewhere, "IncidentFeed")
                .await
        );
    }

    #[tokio::test]
    async fn a_read_by_no_one_or_across_projects_is_the_primarys() {
        let router = ReadReplicaRouter::new(true);
        assert!(
            !router
                .may_read_from_replica(&InteractionProps::root(), "Incident")
                .await
        );
        let without_project = InteractionProps::for_user(READER, None::<String>);
        assert!(
            !router
                .may_read_from_replica(&without_project, "Incident")
                .await
        );
        let mut across = user(READER, PROJECT);
        across.is_multi_tenant_request = true;
        assert!(!router.may_read_from_replica(&across, "Incident").await);
        // None of them is a read the replica could have served.
        assert_eq!(router.stats().routing(), ReadReplicaRouting::default());
    }

    #[tokio::test]
    async fn a_mark_lasts_the_window_and_is_written_again_after_half_of_it() {
        let marks = Marks::new();
        let window = Duration::from_millis(400);
        let router = ReadReplicaRouter::new(true)
            .with_marks(marks.clone())
            .with_window(window);
        assert!(router.marks_are_shared());
        let reader = user(READER, PROJECT);
        let writer = user(WRITER, PROJECT);
        router.mark_write(&writer, "Incident", &[]).await;
        assert_eq!(marks.writes.load(Ordering::SeqCst), 2);
        // As the write is done: the marks are fresh, and not written again.
        router
            .mark_write(&writer, "Incident", &[PROJECT.to_string()])
            .await;
        assert_eq!(marks.writes.load(Ordering::SeqCst), 2);
        assert!(!router.may_read_from_replica(&reader, "Incident").await);
        tokio::time::sleep(window / 2 + Duration::from_millis(20)).await;
        router.mark_write(&writer, "Incident", &[]).await;
        assert_eq!(marks.writes.load(Ordering::SeqCst), 4);
        // The window is up, counted from the last write.
        tokio::time::sleep(window + Duration::from_millis(50)).await;
        assert!(router.may_read_from_replica(&reader, "Incident").await);
        assert!(router.may_read_from_replica(&writer, "Incident").await);
    }

    #[tokio::test]
    async fn the_marks_of_one_router_keep_the_reads_of_another_on_the_primary() {
        // Two processes sharing one store of marks, as two servers share Valkey.
        let marks = Marks::new();
        let one = ReadReplicaRouter::new(true).with_marks(marks.clone());
        let other = ReadReplicaRouter::new(true).with_marks(marks.clone());
        let reader = user(READER, PROJECT);
        one.mark_write(&user(WRITER, PROJECT), "IncidentFeed", &[])
            .await;
        assert!(!other.may_read_from_replica(&reader, "IncidentFeed").await);
        assert!(other.may_read_from_replica(&reader, "AlertFeed").await);
        // Without a shared store, each process knows only its own writes.
        let alone = ReadReplicaRouter::new(true);
        assert!(!alone.marks_are_shared());
        assert!(alone.may_read_from_replica(&reader, "IncidentFeed").await);
    }

    #[tokio::test]
    async fn reads_are_the_primarys_for_a_window_while_the_marks_cannot_be_asked() {
        for hangs in [false, true] {
            let marks = Marks::new();
            let window = Duration::from_millis(300);
            let router = ReadReplicaRouter::new(true)
                .with_marks(marks.clone())
                .with_window(window);
            let reader = user(READER, PROJECT);
            let broken = if hangs { &marks.hangs } else { &marks.fails };
            broken.store(true, Ordering::SeqCst);
            let started = Instant::now();
            // A write goes on without its marks, and is not held up by them.
            router
                .mark_write(&user(WRITER, PROJECT), "Incident", &[])
                .await;
            assert!(started.elapsed() < Duration::from_secs(2));
            broken.store(false, Ordering::SeqCst);
            // Its marks are missing, so no read is the replica's for a window.
            assert!(!router.may_read_from_replica(&reader, "Alert").await);
            tokio::time::sleep(window + Duration::from_millis(50)).await;
            assert!(router.may_read_from_replica(&reader, "Alert").await);
            // A read that cannot ask is the primary's too.
            broken.store(true, Ordering::SeqCst);
            assert!(!router.may_read_from_replica(&reader, "Alert").await);
            assert_eq!(router.stats().routing().kept_on_primary_for_marks, 2);
        }
    }

    #[tokio::test]
    async fn without_a_replica_no_mark_is_written_or_read() {
        let marks = Marks::new();
        let router = ReadReplicaRouter::default().with_marks(marks.clone());
        let writer = user(WRITER, PROJECT);
        router
            .mark_write(&writer, "Incident", &[PROJECT.to_string()])
            .await;
        router.mark_table_write(PROJECT, "Incident").await;
        assert!(!router.may_read_from_replica(&writer, "Incident").await);
        assert_eq!(marks.writes.load(Ordering::SeqCst), 0);
        assert_eq!(router.stats().routing(), ReadReplicaRouting::default());
    }

    #[tokio::test]
    async fn marks_without_valkey_are_never_turned_away_and_go_when_their_window_is_up() {
        let marks = InProcessMarks::default();
        let short = Duration::from_millis(1);
        for n in 0..MAX_REMEMBERED_MARKS {
            marks
                .set(&format!("old-{n}"), "1".to_string(), short)
                .await
                .ok();
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
        // Full of marks whose window is up: the next is kept, and they go.
        marks
            .set("new", "1".to_string(), Duration::from_secs(60))
            .await
            .ok();
        assert_eq!(marks.get("new").await.ok().flatten().as_deref(), Some("1"));
        assert_eq!(marks.until.lock().len(), 1);
        assert_eq!(marks.get("old-0").await.ok().flatten(), None);
        marks.delete("new").await.ok();
        assert_eq!(marks.get("new").await.ok().flatten(), None);
    }

    #[test]
    fn only_the_replicas_own_failures_are_the_primarys_to_serve() {
        let io = std::io::Error::from(std::io::ErrorKind::ConnectionRefused);
        for failure in [
            sqlx::Error::Io(io),
            sqlx::Error::PoolTimedOut,
            sqlx::Error::PoolClosed,
            sqlx::Error::WorkerCrashed,
            sqlx::Error::Protocol("unexpected end of stream".to_string()),
        ] {
            assert!(is_replica_failure(&failure), "{failure}");
            assert!(!is_recovery_conflict(&failure), "{failure}");
        }
        for own in [
            sqlx::Error::RowNotFound,
            sqlx::Error::ColumnNotFound("lagInMs".to_string()),
        ] {
            assert!(!is_replica_failure(&own), "{own}");
        }
    }

    #[tokio::test]
    async fn a_replica_left_alone_counts_each_read_the_primary_serves_for_it(
    ) -> Result<(), sqlx::Error> {
        // Nothing listens on port 1.
        let pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(500))
            .connect_lazy("postgres://reader:s3cret@127.0.0.1:1/oneuptimedb")?;
        let replica = ReplicaReads::new(pool, Arc::default());
        assert!(replica.connection().await.is_none());
        let first = replica.stats().fallbacks();
        assert_eq!(first.count, 1);
        let why = first.last_error.clone().unwrap_or_default();
        assert!(!why.contains("s3cret"), "{why}");
        // Left alone: no wait, and each read the primary serves counts.
        let started = Instant::now();
        assert!(replica.connection().await.is_none());
        assert!(started.elapsed() < Duration::from_millis(100));
        let second = replica.stats().fallbacks();
        assert_eq!(second.count, 2);
        assert_eq!(second.last_error, first.last_error);
        Ok(())
    }

    #[test]
    fn lists_from_replica_tables_account_for_every_time_ordered_id_table() {
        // `@TimeOrderedIds` tables intentionally kept on the primary (instance health/admin
        // records and mutable time/reminder logs).
        const PRIMARY_ONLY_TIME_ORDERED_TABLES: &[&str] = &[
            "InstanceCapacitySample",
            "InstanceChangeEvent",
            "InstanceHealthCheckRun",
            "InstanceHealthLog",
            "OnCallDutyPolicyTimeLog",
            "ServerEmailLog",
            "UserOnCallShiftReminderLog",
        ];

        let listed: std::collections::BTreeSet<&str> =
            LISTS_FROM_REPLICA_TABLES.iter().copied().collect();
        let exempt: std::collections::BTreeSet<&str> =
            PRIMARY_ONLY_TIME_ORDERED_TABLES.iter().copied().collect();
        assert_eq!(
            listed.len(),
            LISTS_FROM_REPLICA_TABLES.len(),
            "duplicate entry in LISTS_FROM_REPLICA_TABLES"
        );
        assert!(
            listed.is_disjoint(&exempt),
            "table appears in both LISTS_FROM_REPLICA_TABLES and PRIMARY_ONLY_TIME_ORDERED_TABLES"
        );

        let time_ordered: std::collections::BTreeSet<&str> = ou_schema_ir::pg_tables()
            .iter()
            .filter(|t| t.has_time_ordered_ids)
            .map(|t| t.table_name)
            .collect();
        let covered: std::collections::BTreeSet<&str> = listed.union(&exempt).copied().collect();
        assert_eq!(
            covered, time_ordered,
            "LISTS_FROM_REPLICA_TABLES is out of step with @TimeOrderedIds tables"
        );
    }
}
