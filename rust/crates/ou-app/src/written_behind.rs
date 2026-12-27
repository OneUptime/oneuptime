//! What a server writes to ClickHouse behind whoever made it, as the server stops: the rows of
//! monitors' logs and metrics, and the metrics of incidents, alerts and scheduled maintenance.
//!
//! They wait in memory, so a server that stops waits for ClickHouse for nearly all the time it
//! has. What ClickHouse has not taken by then goes to the job queue, which is in PostgreSQL, and
//! a server that runs writes it once ClickHouse answers (#17336).

use std::io::{Read, Write};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use ou_db_ch::{ClickHouseClient, RowsLeft};
use ou_domain_platform::security_data_arrivals::SecurityDataArrivals;
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_monitor::history::MONITOR_METRIC_TABLE;
use ou_workers::catalog::{
    DomainExecutorRegistry, DomainJobExecutor, JobDomain, JobExecutionResult, JobKind, JobSpec,
};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::queues::QueueName;
use ou_workers::waiting_telemetry;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::database::{MetricsBehind, Work};

/// The time a server that stops keeps for handing on what ClickHouse did not take.
pub(crate) const HANDED_ON_WITHIN: Duration = Duration::from_secs(5);

/// The most changes of records in one job.
const CHANGES_OF_A_JOB: usize = 1_000;

/// How long a job waits before it looks for ClickHouse again.
const LOOKS_AGAIN_AFTER: Duration = Duration::from_secs(30);

/// Writes rows ([`PackedRows`]).
const ROWS_JOB: &str = "Telemetry:WriteRowsOfStoppedServer";

/// Writes the metrics of records ([`Changes`]).
const METRICS_JOB: &str = "Telemetry:WriteRecordMetricsOfStoppedServer";

static JOBS: [JobSpec; 2] = [one_off(ROWS_JOB), one_off(METRICS_JOB)];

const fn one_off(name: &'static str) -> JobSpec {
    JobSpec {
        name,
        domain: JobDomain::Telemetry,
        kind: JobKind::OneOff,
        queue: QueueName::Worker,
        timeout_ms: 10 * 60 * 1000,
        allow_overlap: false,
        is_enterprise: false,
    }
}

/// The rows of one insert, as their job holds them.
#[derive(Debug, Serialize, Deserialize)]
struct PackedRows {
    table: String,
    /// A JSON object a line, compressed with gzip, as base64.
    rows: String,
    /// What every server knows of the rows by, for those that monitors judge by: until they are
    /// written, what is read of that time is not all there is (#18654).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    holder: Option<String>,
}

impl PackedRows {
    fn of(left: &RowsLeft) -> std::io::Result<Self> {
        let mut gzip = GzEncoder::new(Vec::new(), Compression::fast());
        gzip.write_all(&left.rows)?;
        let is_judged_by = left.table == MONITOR_METRIC_TABLE;
        Ok(Self {
            table: left.table.clone(),
            rows: STANDARD.encode(gzip.finish()?),
            holder: is_judged_by.then(|| Uuid::new_v4().to_string()),
        })
    }

    fn unpacked(&self) -> Result<Vec<u8>, HandlerError> {
        let gzip = STANDARD.decode(&self.rows).map_err(unreadable)?;
        let mut rows = Vec::new();
        GzDecoder::new(gzip.as_slice())
            .read_to_end(&mut rows)
            .map_err(unreadable)?;
        Ok(rows)
    }
}

/// Changes of records whose metrics are to be written, as their job holds them.
#[derive(Debug, Deserialize)]
struct Changes {
    #[serde(deserialize_with = "known_changes")]
    changes: Vec<Work>,
}

/// Those that this version knows: one that another version left in words of its own holds up none
/// of the others.
fn known_changes<'de, D: Deserializer<'de>>(changes: D) -> Result<Vec<Work>, D::Error> {
    let changes = Vec::<Value>::deserialize(changes)?;
    let known = changes.iter().filter_map(|change| {
        let known = Work::deserialize(change);
        if let Err(error) = &known {
            tracing::warn!(%error, "a change whose metrics another server left is not known here");
        }
        known.ok()
    });
    Ok(known.collect())
}

/// What this process writes to ClickHouse behind whoever made it, and finishes before it stops.
#[derive(Debug, Clone)]
pub(crate) struct WrittenBehind {
    /// The rows of monitors' logs and metrics.
    pub(crate) clickhouse: ClickHouseClient,
    /// The metrics of incidents, alerts and scheduled maintenance.
    pub(crate) metrics: Option<MetricsBehind>,
    /// The projects whose data it stored, which Valkey is told of.
    pub(crate) arrivals: Option<SecurityDataArrivals>,
    /// Where the job queue is.
    pub(crate) postgres: PgPool,
}

impl WrittenBehind {
    /// Writes what is left within `budget`, and hands on within `reserve` what ClickHouse has
    /// not taken by then.
    pub(crate) async fn finish(&self, budget: Duration, reserve: Duration) {
        let written = tokio::time::timeout(budget, async {
            // What a last incident changed is still being written when the last check is judged.
            if let Some(metrics) = &self.metrics {
                metrics.finish().await;
            }
            self.clickhouse.finish_behind().await;
            if let Some(arrivals) = &self.arrivals {
                arrivals.write().await;
            }
        });
        if written.await.is_ok() {
            return;
        }
        let bytes = self.clickhouse.bytes_behind();
        let records = self.metrics.as_ref().map_or(0, MetricsBehind::waiting);
        let error = match tokio::time::timeout(reserve, self.hand_on()).await {
            Ok(Ok(())) => {
                tracing::warn!(
                    bytes,
                    records,
                    "graceful shutdown: ClickHouse did not take the last monitor logs and metrics in time. They wait in PostgreSQL, and a server writes them once ClickHouse answers"
                );
                return;
            }
            Ok(Err(error)) => error,
            Err(_) => "PostgreSQL did not take them in time".to_string(),
        };
        tracing::error!(
            bytes,
            records,
            error,
            "graceful shutdown: ClickHouse did not take the last monitor logs and metrics in time, and not all of them could be kept in PostgreSQL. The others are lost"
        );
    }

    /// Queues the jobs that write what ClickHouse has not. The error is the last of those that
    /// could not be queued: the others are queued all the same.
    async fn hand_on(&self) -> Result<(), String> {
        let queue = PgJobQueue::new(self.postgres.clone());
        let waited = self.clickhouse.oldest_behind(MONITOR_METRIC_TABLE);
        let waited = waited.unwrap_or_default();
        let rows = self.clickhouse.take_behind();
        let changes = self.metrics.as_ref().map(MetricsBehind::take);
        let mut handed_on = Ok(());
        for changes in changes.unwrap_or_default().chunks(CHANGES_OF_A_JOB) {
            let job = job(METRICS_JOB, &json!({ "changes": changes }));
            if let Err(error) = queue.enqueue(&job).await {
                handed_on = Err(error.to_string());
            }
        }
        for left in rows {
            let packed = tokio::task::spawn_blocking(move || PackedRows::of(&left))
                .await
                .map_err(std::io::Error::other)
                .and_then(|packed| packed);
            let queued = match packed {
                Ok(packed) => self.queue_rows(&queue, &packed, waited).await,
                Err(error) => Err(error.to_string()),
            };
            if let Err(error) = queued {
                handed_on = Err(error);
            }
        }
        handed_on
    }

    /// Queues the job that writes `rows`, the oldest of which have `waited`. That they wait is
    /// told first: the job may run at once, and says that they do no longer.
    async fn queue_rows(
        &self,
        queue: &PgJobQueue,
        rows: &PackedRows,
        waited: Duration,
    ) -> Result<(), String> {
        if let Some(holder) = &rows.holder {
            let told = waiting_telemetry::waits_in_a_job(&self.postgres, holder, waited).await;
            if let Err(error) = told {
                tracing::warn!(
                    %error,
                    "graceful shutdown: it could not be noted that what monitors measured waits in a job: until it has run, criteria over a period of time take it for missing"
                );
            }
        }
        let queued = queue.enqueue(&job(ROWS_JOB, &json!(rows))).await;
        if let Err(error) = queued {
            say_stored(&self.postgres, rows.holder.as_ref()).await;
            return Err(error.to_string());
        }
        Ok(())
    }
}

/// Says that the rows known by `holder` wait no longer. When that fails they count for an hour at
/// most.
async fn say_stored(postgres: &PgPool, holder: Option<&String>) {
    let Some(holder) = holder else {
        return;
    };
    let said = waiting_telemetry::stored(postgres, std::slice::from_ref(holder)).await;
    if let Err(error) = said {
        tracing::warn!(
            %error,
            "it could not be noted that what monitors measured waits no longer: they judge no check over a period of time until it counts no more"
        );
    }
}

fn job(name: &str, data: &Value) -> EnqueueJob {
    EnqueueJob::new(
        QueueName::Worker.as_str(),
        json!({ "jobName": name, "data": data }),
    )
}

/// Registers the jobs that write to `clickhouse`, and through `metrics`, what a server that
/// stopped could not.
pub(crate) fn register_executors(
    executors: &mut DomainExecutorRegistry,
    postgres: PgPool,
    clickhouse: ClickHouseClient,
    metrics: Option<MetricsBehind>,
) {
    let writes: Arc<dyn DomainJobExecutor> = Arc::new(WritesWhatWasLeft {
        postgres,
        clickhouse,
        metrics,
    });
    executors.register_extra_jobs(&JOBS);
    for spec in &JOBS {
        executors.register_job(spec.name, Arc::clone(&writes));
    }
}

/// Writes what [`WrittenBehind::finish`] handed on.
#[derive(Debug)]
struct WritesWhatWasLeft {
    postgres: PgPool,
    clickhouse: ClickHouseClient,
    metrics: Option<MetricsBehind>,
}

#[async_trait]
impl DomainJobExecutor for WritesWhatWasLeft {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        // First it has to answer: a server that hangs reads what was sent to it once it goes on,
        // so rows sent every half minute until then would all be written.
        if !self.clickhouse.is_there().await {
            return Err(not_yet("ClickHouse does not answer"));
        }
        if spec.name == ROWS_JOB {
            let left: PackedRows = data_of(ctx)?;
            let rows = left.unpacked()?;
            let bytes = rows.len();
            let written = self.clickhouse.insert_left(&left.table, rows.into());
            written.await.map_err(|(_, error)| not_yet(error))?;
            say_stored(&self.postgres, left.holder.as_ref()).await;
            return Ok(JobExecutionResult {
                records_processed: 1,
                summary: format!("{}: wrote {bytes} bytes to {}", spec.name, left.table),
            });
        }
        let Changes { changes } = data_of(ctx)?;
        let Some(metrics) = &self.metrics else {
            return Err(HandlerError::Failed(
                "This server writes no metrics of records.".to_string(),
            ));
        };
        let count = changes.len();
        metrics.write_left(changes).await.map_err(|error| {
            if error.is_for_now() {
                not_yet(error)
            } else {
                HandlerError::Failed(error.to_string())
            }
        })?;
        Ok(JobExecutionResult {
            records_processed: u64::try_from(count).unwrap_or(u64::MAX),
            summary: format!("{}: wrote the metrics of {count} changes", spec.name),
        })
    }
}

fn data_of<T: DeserializeOwned>(ctx: &WorkerJobContext) -> Result<T, HandlerError> {
    let data = ctx.payload.get("data").unwrap_or(&ctx.payload);
    T::deserialize(data).map_err(unreadable)
}

fn unreadable(error: impl std::fmt::Display) -> HandlerError {
    HandlerError::Failed(format!("The job's data cannot be read: {error}"))
}

/// ClickHouse does not take it for now: the job looks again later, which is not one of its tries.
fn not_yet(reason: impl std::fmt::Display) -> HandlerError {
    HandlerError::NotItsTurn {
        wait: LOOKS_AGAIN_AFTER,
        reason: reason.to_string(),
    }
}
