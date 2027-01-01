//! `ServerMonitor:CheckOnlineStatus` (Node's job of the same name): every minute, every enabled
//! Server monitor of an active project whose agent has been silent for three minutes is judged as of
//! now. Nothing arrives from a server that went down, so nothing else notices it.
//!
//! The silent monitors are read in pages by id until none is left, and those whose criteria ask "Is
//! Online" are judged by the workers of the `MonitorIngest` queue. A run that is out of time says how
//! many it did not look at, and the next one starts with these ([`ou_workers::rotation`]).

use super::{
    parse_optional_timestamp, SERVER_MONITOR_CHECK_ONLINE_STATUS_JOB,
    SERVER_MONITOR_STALE_CUTOFF_IN_MINUTES,
};
use crate::criteria::check_on;
use crate::criteria_types::monitor_type;
use crate::evaluator::PgMonitorEvaluator;
use crate::heartbeat_state::{
    HeartbeatArrivalKind, MonitorHeartbeatState, SERVER_REPORT_WRITE_EVERY_SECONDS,
};
use crate::incoming_jobs::MonitorIngestQueueSink;
use crate::incoming_request::{iso_time, object_id_json};
use crate::lock_renewal::LockLeaseRenewer;
use crate::monitor_sweep::{
    cut_where_steps_are_large, hold_sweep_lock, next_page_size, sweep_lock_renewer, DueMonitor,
    JudgedPage, SweepClock, SweepJudges, MONITOR_SWEEP_CONCURRENCY, SWEEP_BATCH_SIZE,
};
use crate::probe_store::ACTIVE_SUBSCRIPTION_STATUSES;
use crate::records::{criteria_of_steps, steps_of_row};
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::{CacheBackend, DistributedLock};
use ou_db_pg::one_of_many;
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::rotation::{read_cursor, RotationRun};
use serde_json::{json, Value};
use sqlx::postgres::PgRow;
use sqlx::{AssertSqlSafe, PgPool, Row};
use std::collections::VecDeque;
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

const JOB: &str = SERVER_MONITOR_CHECK_ONLINE_STATUS_JOB;

/// The enabled Server monitors of active projects that are silent since `$3`, of the ids after `$4`
/// and up to `$5`.
macro_rules! silent_servers {
    () => {
        r#"
    FROM "Monitor" m
    JOIN "Project" p ON p."_id" = m."projectId"
    WHERE m."monitorType" = $1
      AND m."isArchived" = false
      AND m."disableActiveMonitoring" = false
      AND m."disableActiveMonitoringBecauseOfManualIncident" = false
      AND m."disableActiveMonitoringBecauseOfScheduledMaintenanceEvent" = false
      AND m."deletedAt" IS NULL
      AND p."deletedAt" IS NULL
      AND p."isBlocked" = false
      AND (p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY($2::text[]))
      AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY($2::text[]))
      AND (m."serverMonitorRequestReceivedAt" IS NULL OR m."serverMonitorRequestReceivedAt" <= $3)
      AND ($4::uuid IS NULL OR m."_id" > $4)
      AND ($5::uuid IS NULL OR m."_id" <= $5)"#
    };
}

/// An agent may send any text as the name of its host and as its version: what is far longer than
/// these ever are is cut.
const PAGE_SQL: &str = concat!(
    r#"SELECT m."_id", m."projectId", m."monitorSteps", m."serverMonitorRequestReceivedAt",
           m."createdAt", m."serverMonitorResponse"->'requestReceivedAt' AS "reportedAt",
           LEFT(m."serverMonitorResponse"->>'hostname', 1000) AS "hostname",
           LEFT(m."serverMonitorResponse"->>'agentVersion', 1000) AS "agentVersion""#,
    silent_servers!(),
    r#" ORDER BY m."_id" ASC LIMIT $6"#
);

const COUNT_SQL: &str = concat!("SELECT COUNT(*)", silent_servers!());

/// Ids that a run has still to look at: those after `after`, up to `up_to`.
#[derive(Debug, Clone, Copy)]
struct IdRange {
    after: Option<Uuid>,
    up_to: Option<Uuid>,
}

struct SilentServer {
    monitor_id: Uuid,
    project_id: Uuid,
    steps: Value,
    /// When its last report came, as the monitor has it, and as the report kept with it says.
    received_at: Option<DateTime<Utc>>,
    reported_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    hostname: Option<String>,
    /// The release of its agent, which says how soon it reports again after an outage.
    agent_version: Option<String>,
}

impl SilentServer {
    fn of_row(row: &PgRow) -> Result<Self, sqlx::Error> {
        let reported_at: Option<Value> = row.try_get("reportedAt")?;
        Ok(Self {
            monitor_id: row.try_get("_id")?,
            project_id: row.try_get("projectId")?,
            steps: steps_of_row(row)?,
            received_at: row.try_get("serverMonitorRequestReceivedAt")?,
            reported_at: parse_optional_timestamp(reported_at.as_ref()),
            created_at: row.try_get("createdAt")?,
            hostname: row.try_get("hostname")?,
            agent_version: row.try_get("agentVersion")?,
        })
    }

    /// The check it is judged on as of `now`. Its `latest` report may not be written to the monitor
    /// yet; one that never reported is silent since it was made.
    fn check(&self, latest: Option<DateTime<Utc>>, now: DateTime<Utc>) -> Value {
        let last_heard_of = latest
            .or(self.received_at)
            .or(self.reported_at)
            .unwrap_or(self.created_at);
        json!({
            "monitorId": object_id_json(self.monitor_id),
            "projectId": object_id_json(self.project_id),
            "onlyCheckRequestReceivedAt": true,
            "requestReceivedAt": iso_time(last_heard_of),
            "hostname": self.hostname.as_deref().unwrap_or_default(),
            "agentVersion": self.agent_version,
            "timeNow": iso_time(now),
        })
    }
}

/// The job that looks for silent servers.
#[derive(Clone)]
pub struct CheckServerOnlineStatusExecutor {
    pool: PgPool,
    evaluator: PgMonitorEvaluator,
    /// When each server last reported: its monitor's row is written every two minutes only.
    heartbeat_state: MonitorHeartbeatState,
    /// Where a run leaves its place to the next one.
    cache: Arc<dyn CacheBackend>,
    lock: Arc<dyn DistributedLock>,
    lock_renewer: Option<Arc<dyn LockLeaseRenewer>>,
    queue: Option<Arc<dyn MonitorIngestQueueSink>>,
    inline_only: bool,
    page_size: i64,
    stale_cutoff_minutes: i64,
}

impl fmt::Debug for CheckServerOnlineStatusExecutor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CheckServerOnlineStatusExecutor")
            .field("has_queue", &self.queue.is_some())
            .field("inline_only", &self.inline_only)
            .field("stale_cutoff_minutes", &self.stale_cutoff_minutes)
            .finish_non_exhaustive()
    }
}

impl CheckServerOnlineStatusExecutor {
    /// Reads monitors from `pool` and has them judged through `evaluator`, one run at a time
    /// (`lock`), each going on where the one before it stopped (`cache`).
    pub fn new(
        pool: PgPool,
        evaluator: PgMonitorEvaluator,
        cache: Arc<dyn CacheBackend>,
        lock: Arc<dyn DistributedLock>,
    ) -> Self {
        let heartbeat_state = evaluator
            .heartbeat_state()
            .cloned()
            .unwrap_or_else(|| MonitorHeartbeatState::with_cache(Arc::clone(&cache)));
        let lock_renewer = sweep_lock_renewer(&evaluator, &lock);
        Self {
            pool,
            evaluator,
            heartbeat_state,
            cache,
            lock,
            lock_renewer,
            queue: None,
            inline_only: false,
            page_size: SWEEP_BATCH_SIZE,
            stale_cutoff_minutes: SERVER_MONITOR_STALE_CUTOFF_IN_MINUTES,
        }
    }

    /// Hands the monitors that are due to the workers of `queue`, on every server of OneUptime.
    #[must_use]
    pub fn with_sweep_queue(mut self, queue: Arc<dyn MonitorIngestQueueSink>) -> Self {
        self.queue = Some(queue);
        self
    }

    /// `MONITOR_SWEEP_INLINE_ONLY`: the run judges them itself, ten side by side.
    #[must_use]
    pub fn with_inline_only(mut self, inline_only: bool) -> Self {
        self.inline_only = inline_only;
        self
    }

    /// How many monitors are read at a time.
    #[cfg(any(test, feature = "testkit"))]
    #[must_use]
    pub fn with_page_size(mut self, page_size: i64) -> Self {
        self.page_size = page_size.max(1);
        self
    }

    /// Overrides the heartbeat state consulted for live arrivals.
    #[cfg(any(test, feature = "testkit"))]
    #[must_use]
    pub fn with_heartbeat_state(mut self, state: MonitorHeartbeatState) -> Self {
        self.heartbeat_state = state;
        self
    }

    /// Overrides the staleness cutoff in minutes (minimum 1 minute).
    #[cfg(any(test, feature = "testkit"))]
    #[must_use]
    pub fn with_stale_cutoff_minutes(mut self, minutes: i64) -> Self {
        self.stale_cutoff_minutes = minutes.max(1);
        self
    }

    /// Looks at every silent server once: first at those after the last one that the run before had
    /// begun with, then at the others, up to that one.
    async fn look_at_all(
        &self,
        ctx: &WorkerJobContext,
        clock: &SweepClock<'_>,
    ) -> Result<JudgedPage, sqlx::Error> {
        let silent_since = self.silent_since(clock.now).await?;
        let begun = read_cursor(self.cache.as_ref(), JOB)
            .await
            .and_then(|id| Uuid::parse_str(&id).ok());
        let mut place = RotationRun::new(self.cache.as_ref(), JOB);
        let mut left = VecDeque::from([IdRange {
            after: begun,
            up_to: None,
        }]);
        if begun.is_some() {
            left.push_back(IdRange {
                after: None,
                up_to: begun,
            });
        }

        let mut all = JudgedPage::default();
        let mut page_size = self.page_size;
        while clock.is_acquired() {
            let Some(range) = left.front_mut() else {
                break;
            };
            let (servers, next) = self.page(silent_since, *range, page_size).await?;
            if let Some((last, next_size)) = next {
                range.after = Some(last);
                page_size = next_size;
            } else {
                left.pop_front();
            }
            let page = self
                .judge_page(ctx, clock, &mut place, silent_since, servers)
                .await;
            all.judged += page.judged;
            all.dispatched += page.dispatched;
            all.not_started += page.not_started;
        }
        for range in left {
            all.not_started += self.count(silent_since, range).await?;
        }
        Ok(all)
    }

    /// Since when a server has to be silent to be looked at: for three minutes in which OneUptime
    /// itself was receiving (#12027).
    async fn silent_since(&self, now: DateTime<Utc>) -> Result<DateTime<Utc>, sqlx::Error> {
        match self.evaluator.receiving_coverage() {
            Some(coverage) => {
                coverage
                    .get_silence_cutoff(self.stale_cutoff_minutes, now)
                    .await
            }
            None => Ok(now - ChronoDuration::minutes(self.stale_cutoff_minutes)),
        }
    }

    /// A page of `page_size` silent servers at the most, and the id that the next one starts after
    /// with its size; `None` when this is the last. It is that of a server which cannot be read,
    /// too.
    async fn page(
        &self,
        silent_since: DateTime<Utc>,
        range: IdRange,
        page_size: i64,
    ) -> Result<(Vec<SilentServer>, Option<(Uuid, i64)>), sqlx::Error> {
        let rows = sqlx::query(AssertSqlSafe(cut_where_steps_are_large(PAGE_SQL)))
            .bind(monitor_type::SERVER)
            .bind(active_statuses())
            .bind(silent_since)
            .bind(range.after)
            .bind(range.up_to)
            .bind(page_size)
            .fetch_all(&self.pool)
            .await?;
        let servers = rows.iter().filter_map(|row| {
            let id = row.try_get("_id").ok();
            one_of_many("monitor", id, SilentServer::of_row(row))
        });
        let last = rows.last().map(|row| row.try_get("_id")).transpose()?;
        let next_size = next_page_size(&rows, page_size, self.page_size)?;
        Ok((servers.collect(), last.zip(next_size)))
    }

    async fn count(&self, silent_since: DateTime<Utc>, range: IdRange) -> Result<u64, sqlx::Error> {
        let count: i64 = sqlx::query_scalar(COUNT_SQL)
            .bind(monitor_type::SERVER)
            .bind(active_statuses())
            .bind(silent_since)
            .bind(range.after)
            .bind(range.up_to)
            .fetch_one(&self.pool)
            .await?;
        Ok(u64::try_from(count).unwrap_or_default())
    }

    async fn judge_page(
        &self,
        ctx: &WorkerJobContext,
        clock: &SweepClock<'_>,
        place: &mut RotationRun<'_>,
        silent_since: DateTime<Utc>,
        mut servers: Vec<SilentServer>,
    ) -> JudgedPage {
        servers.retain(|server| should_process_server_monitor(&server.steps));
        let ids: Vec<Uuid> = servers.iter().map(|server| server.monitor_id).collect();
        let latest = self
            .heartbeat_state
            .get_latest_arrivals(HeartbeatArrivalKind::ServerReport, &ids)
            .await;
        let latest = |server: &SilentServer| latest.get(&server.monitor_id).copied();
        // The row says when the server last reported, or up to two minutes earlier. The reports
        // since are forgotten with a restart, of this server or of its Valkey.
        let unwritten = Duration::from_secs(SERVER_REPORT_WRITE_EVERY_SECONDS);
        let may_have_reported_at = |server: &SilentServer| {
            latest(server).or_else(|| server.received_at.map(|written| written + unwritten))
        };
        let now = clock.now();
        let due = servers
            .iter()
            .filter(|server| may_have_reported_at(server).is_none_or(|at| at <= silent_since))
            .map(|server| DueMonitor {
                monitor_id: server.monitor_id,
                project_id: server.project_id,
                check: server.check(latest(server), now),
            })
            .collect();

        let judges = SweepJudges {
            job_name: JOB,
            kind: "server-monitor",
            queue: self.queue.as_deref().filter(|_| !self.inline_only),
            concurrency: MONITOR_SWEEP_CONCURRENCY,
        };
        let evaluator = &self.evaluator;
        let judge = |check: Value| {
            let evaluator = evaluator.clone();
            async move { evaluator.evaluate_server_monitor(&check, None, now).await }
        };
        judges.judge(ctx, clock, Some(place), due, judge).await
    }
}

fn active_statuses() -> Vec<String> {
    ACTIVE_SUBSCRIPTION_STATUSES
        .iter()
        .map(ToString::to_string)
        .collect()
}

#[async_trait]
impl DomainJobExecutor for CheckServerOnlineStatusExecutor {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let Some(guard) = hold_sweep_lock(JOB, &self.lock, self.lock_renewer.clone()).await? else {
            return Ok(JobExecutionResult {
                records_processed: 0,
                summary: format!("{JOB}: another sweep was running"),
            });
        };
        let clock = SweepClock {
            started: Instant::now(),
            now: Utc::now(),
            deadline: &ctx.deadline,
            guard: &guard,
            has_renewer: self.lock_renewer.is_some(),
        };
        let looked_at = self.look_at_all(ctx, &clock).await;
        guard.release().await;
        let JudgedPage {
            judged,
            dispatched,
            not_started,
        } = looked_at
            .map_err(|error| HandlerError::failed_because(format!("{JOB}: {error}"), &error))?;

        let how = if dispatched > 0 {
            "dispatched to MonitorIngest"
        } else {
            "judged"
        };
        let mut summary = format!("{JOB}: {judged} monitors {how}");
        if not_started > 0 {
            tracing::warn!(
                "{JOB}: there was no time to look at {not_started} silent servers; the next run starts with them."
            );
            summary = format!("{summary}, {not_started} left to the next run");
        }
        Ok(JobExecutionResult {
            records_processed: judged,
            summary,
        })
    }
}

/// Registers [`CheckServerOnlineStatusExecutor`] on `registry` under
/// `"ServerMonitor:CheckOnlineStatus"`.
pub fn register_server_monitor_executor(
    registry: &mut DomainExecutorRegistry,
    executor: Arc<CheckServerOnlineStatusExecutor>,
) {
    registry.register_job(JOB, executor);
}

/// Returns `true` when any criteria on `steps` includes an `"Is Online"` filter
/// (`CheckOnlineStatus.shouldProcessRequest`).
pub fn should_process_server_monitor(steps: &Value) -> bool {
    criteria_of_steps(steps).into_iter().any(|criteria| {
        criteria
            .get("filters")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .any(|f| f.get("checkOn").and_then(Value::as_str) == Some(check_on::IS_ONLINE))
    })
}
