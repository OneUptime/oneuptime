//! What checks logged before 18.4.0 is in a table of its own, which nothing reads any more. After
//! an upgrade a job moves what is still kept of it to the table a monitor's Logs are read from, the
//! newest day first, and drops the former one (#12646).
//!
//! The migration only queues the job: a server opens once its migrations are done, and a long log
//! must hold up none of its checks and pages.

use crate::catalog::{
    DomainExecutorRegistry, DomainJobExecutor, JobDomain, JobExecutionResult, JobKind, JobSpec,
};
use crate::cron::{HandlerError, WorkerJobContext};
use crate::execution::JobDeadline;
use crate::executors::support::ExecutorDeps;
use crate::queues::QueueName;
use async_trait::async_trait;
use ou_config::ClickHouseSettings;
use ou_db_ch::{quote_clickhouse_string, ClickHouseClient, ClickHouseError};
use ou_jobs::{EnqueueJob, JobError, PgJobQueue};
use serde::Deserialize;
use serde_json::json;
use sqlx::PgPool;
use std::sync::Arc;
use std::time::{Duration, Instant};

const MOVE_LOGS_JOB: &str = "MonitorLog:MoveLogsOfFormerTable";

static JOBS_NODE_DID_NOT_HAVE: [JobSpec; 1] = [JobSpec {
    name: MOVE_LOGS_JOB,
    domain: JobDomain::Monitor,
    kind: JobKind::OneOff,
    queue: QueueName::Worker,
    // Longer than a run begins days for and its last one takes.
    timeout_ms: 30 * 60 * 1000,
    allow_overlap: false,
    is_enterprise: false,
}];

/// Where servers before 18.4.0 logged checks, and the table its rows are in.
const FORMER_TABLE: &str = "MonitorLogV3";
const FORMER_STORAGE: &str = "MonitorLogV3Local";
/// Where checks are logged now: the same columns, sorted by the monitor before the time.
const TABLE: &str = "MonitorLogV4";
const COLUMNS: &str = "projectId, monitorId, time, logBody, retentionDate, _id, createdAt";

/// A copy leaves memory and processors to what comes in meanwhile, and is stored before the rows
/// it was made of go.
const COPY_SETTINGS: [(&str, &str); 4] = [
    ("distributed_foreground_insert", "1"),
    ("max_threads", "1"),
    ("min_insert_block_size_rows", "65536"),
    ("min_insert_block_size_bytes", "67108864"),
];

/// How long a run waits for the copy of a day. ClickHouse goes on with one that takes longer, and
/// the next runs wait for it.
const COPY_ANSWERS_WITHIN: Duration = Duration::from_secs(10 * 60);

/// How long a run begins days for, before other jobs have their turn.
const BEGINS_DAYS_FOR: Duration = Duration::from_secs(10 * 60);

/// Until the next run when ClickHouse does not answer, or still copies.
const A_MOMENT: Duration = Duration::from_secs(30);

/// Until the next run when a server from before the upgrade still logs checks, or a step failed.
const AN_HOUR: Duration = Duration::from_secs(60 * 60);

/// Queues the move, once however often an upgrade is begun again.
pub async fn queue_move(pool: &PgPool) -> Result<(), JobError> {
    let job = EnqueueJob {
        idempotency_key: Some(MOVE_LOGS_JOB.to_string()),
        ..EnqueueJob::new(
            QueueName::Worker.as_str(),
            json!({ "jobName": MOVE_LOGS_JOB }),
        )
    };
    PgJobQueue::new(pool.clone()).enqueue(&job).await?;
    Ok(())
}

pub(crate) fn register(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    let executor = MoveLogs { deps: deps.clone() };
    registry.register_job(MOVE_LOGS_JOB, Arc::new(executor));
    registry.register_extra_jobs(&JOBS_NODE_DID_NOT_HAVE);
}

#[derive(Debug)]
struct MoveLogs {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for MoveLogs {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let clickhouse = self.deps.clickhouse.as_ref();
        let clickhouse = clickhouse.ok_or_else(|| HandlerError::Failed("no ClickHouse".into()))?;
        if !clickhouse.is_there().await {
            return Err(later(A_MOMENT, "ClickHouse does not answer"));
        }
        let former = FormerLogs {
            clickhouse: clickhouse
                .reading_from_primary()
                .with_request_timeout(COPY_ANSWERS_WITHIN)
                .map_err(not_moved)?,
            cluster: ClickHouseSettings::cluster_of(&self.deps.env),
        };
        let days = former.move_all(&ctx.deadline_or_shutdown()).await?;
        tracing::info!("What checks logged before 18.4.0 is in the Logs of their monitors.");
        Ok(JobExecutionResult {
            records_processed: days,
            summary: "What checks logged before 18.4.0 is moved, and its table is gone."
                .to_string(),
        })
    }
}

/// The job goes on after `wait`, and the run is not one of its tries.
fn later(wait: Duration, reason: impl std::fmt::Display) -> HandlerError {
    HandlerError::NotItsTurn {
        wait,
        reason: reason.to_string(),
    }
}

fn not_moved(error: ClickHouseError) -> HandlerError {
    tracing::warn!(
        %error,
        "What checks logged before 18.4.0 is not in the Logs of their monitors yet. Moving it is tried again in an hour."
    );
    later(AN_HOUR, error)
}

/// A day of the former table that holds a check which is still kept.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Day {
    /// Such as 20261225, which is also what its partition is called.
    day: u32,
    /// Whether a server logged a check of it within the last hour.
    is_written: bool,
}

struct FormerLogs {
    clickhouse: ClickHouseClient,
    cluster: String,
}

impl FormerLogs {
    /// Moves what is still kept, and drops the former tables once nothing is left in them. How
    /// many days it moved.
    async fn move_all(&self, ends: &JobDeadline) -> Result<u64, HandlerError> {
        let began = Instant::now();
        let mut moved = 0;
        if let Some(storage) = self.storage().await.map_err(not_moved)? {
            if self.is_copying().await.map_err(not_moved)? {
                return Err(later(A_MOMENT, "ClickHouse still copies a day"));
            }
            let days = self.days().await.map_err(not_moved)?;
            for day in &days {
                if ends.has_passed() || began.elapsed() >= BEGINS_DAYS_FOR {
                    return Err(later(Duration::ZERO, "the next run moves the other days"));
                }
                self.copy(day.day).await.map_err(not_moved)?;
                if !day.is_written {
                    self.drop_day(storage, day.day).await.map_err(not_moved)?;
                    moved += 1;
                }
            }
            if days.iter().any(|day| day.is_written) {
                let why = "a server from before the upgrade logged checks within the last hour";
                return Err(later(AN_HOUR, why));
            }
        }
        self.drop_tables().await.map_err(not_moved)?;
        Ok(moved)
    }

    /// The table that holds the former rows; none once they are moved.
    async fn storage(&self) -> Result<Option<&'static str>, ClickHouseError> {
        #[derive(Deserialize)]
        struct Table {
            engine: String,
        }
        let sql = format!(
            "SELECT engine FROM system.tables WHERE database = {} AND name = '{FORMER_TABLE}'",
            quote_clickhouse_string(self.clickhouse.database())
        );
        let tables: Vec<Table> = self.clickhouse.query_json_rows(&sql).await?;
        Ok(tables.first().map(|table| {
            // The first servers to have it kept its rows in the table itself.
            if table.engine == "Distributed" {
                FORMER_STORAGE
            } else {
                FORMER_TABLE
            }
        }))
    }

    /// What the copies are called while ClickHouse works on them, but for their day.
    fn copy_name(&self) -> String {
        format!("move-former-monitor-logs:{}:", self.clickhouse.database())
    }

    /// Whether any server of the cluster still copies a day: one goes on when the run that asked
    /// for it was stopped, and a second copy beside it would write its rows twice.
    async fn is_copying(&self) -> Result<bool, ClickHouseError> {
        let sql = format!(
            "SELECT count() FROM clusterAllReplicas({}, system.processes) \
             WHERE startsWith(initial_query_id, {})",
            quote_clickhouse_string(&self.cluster),
            quote_clickhouse_string(&self.copy_name())
        );
        let running = self.clickhouse.execute(&sql).await?;
        Ok(running.trim() != "0")
    }

    async fn days(&self) -> Result<Vec<Day>, ClickHouseError> {
        let sql = format!(
            "SELECT toYYYYMMDD(time) AS day, toBool(max(createdAt) > now() - INTERVAL 1 HOUR) AS isWritten \
             FROM {FORMER_TABLE} WHERE retentionDate >= now() GROUP BY day ORDER BY day DESC"
        );
        self.clickhouse.query_json_rows(&sql).await
    }

    /// Copies what is still kept of `day`, but for what an earlier run copied.
    async fn copy(&self, day: u32) -> Result<(), ClickHouseError> {
        let sql = format!(
            "INSERT INTO {TABLE} ({COLUMNS}) SELECT {COLUMNS} FROM {FORMER_TABLE} \
             WHERE toYYYYMMDD(time) = {day} AND retentionDate >= now() \
             AND _id GLOBAL NOT IN (SELECT _id FROM {TABLE} WHERE toYYYYMMDD(time) = {day})"
        );
        let name = format!("{}{day}", self.copy_name());
        let settings = [COPY_SETTINGS.as_slice(), &[("query_id", name.as_str())]].concat();
        self.clickhouse
            .execute_with_settings(&sql, &settings)
            .await?;
        Ok(())
    }

    async fn drop_day(&self, storage: &str, day: u32) -> Result<(), ClickHouseError> {
        let sql = format!(
            "ALTER TABLE {storage} ON CLUSTER {} DROP PARTITION ID '{day}'",
            quote_clickhouse_string(&self.cluster)
        );
        let settings = [("max_partition_size_to_drop", "0")];
        self.clickhouse
            .execute_with_settings(&sql, &settings)
            .await?;
        Ok(())
    }

    /// The one that is read first: while it is there, the next run looks for days.
    async fn drop_tables(&self) -> Result<(), ClickHouseError> {
        for table in [FORMER_TABLE, FORMER_STORAGE] {
            let sql = format!(
                "DROP TABLE IF EXISTS {table} ON CLUSTER {}",
                quote_clickhouse_string(&self.cluster)
            );
            let settings = [("max_table_size_to_drop", "0")];
            self.clickhouse
                .execute_with_settings(&sql, &settings)
                .await?;
        }
        Ok(())
    }
}
