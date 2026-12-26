//! Monitor raw ingest consumers, probe test/SNMP/network-device consumers, waiting workflow recovery, and video call executors.

use std::collections::HashSet;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use crate::features::Composition;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_cache::CacheBackend;
use ou_config::EnvSource;
use ou_db_ch::ClickHouseClient;
use ou_domain_incidents::call_transcripts::CallTranscripts;
use ou_domain_incidents::state::DomainError;
use ou_jobs::EnqueueJob;
use ou_model_hooks::DashboardUrl;
use ou_monitor::evaluator::PgMonitorEvaluator;
use ou_monitor::ingest_jobs::{IngestError, IngestJob};
use ou_monitor::network_device_stale::run_stale_poll_sweep;
use ou_monitor::network_device_walk::process_network_device_poll;
use ou_monitor::receiving_coverage::ReceivingCoverage;
use ou_monitor::snmp_trap_queue::WaitingSnmpTraps;
use ou_monitor::snmp_trap_routing::SnmpTrapHistory;
use ou_monitor::telemetry_monitor::{IncomingEmailIngestJob, ServerMonitorIngestJob};
use ou_telemetry::named_logs::NamedLogFiler;
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext, WorkerJobHandler};
use ou_workers::queues::QueueName;
use ou_workers::{PgQueueBackend, WorkerQueueBackend, WorkerRuntime};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use super::monitor_test_results::ProbeMonitorTestConsumer;

// ============================================================================
// #14141, #14020 & #14428: Real ou-monitor sweep executors & raw monitor-ingest consumers
// ============================================================================

/// Real `NetworkDeviceMonitor:CheckStalePolls` sweep backed by
/// [`ou_monitor::network_device_stale::run_stale_poll_sweep`] (`#14428`).
#[derive(Clone)]
pub(super) struct NetworkDeviceStalePollsExecutor {
    pub(super) pool: PgPool,
    pub(super) evaluator: PgMonitorEvaluator,
    pub(super) receiving_coverage: ReceivingCoverage,
    pub(super) cache: Option<Arc<dyn CacheBackend>>,
}

impl std::fmt::Debug for NetworkDeviceStalePollsExecutor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NetworkDeviceStalePollsExecutor")
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl DomainJobExecutor for NetworkDeviceStalePollsExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        if ctx.deadline.has_passed() {
            return Ok(JobExecutionResult {
                records_processed: 0,
                summary: format!("{}: deadline passed", spec.name),
            });
        }
        let now = Utc::now();
        let remaining_secs = ctx
            .deadline
            .remaining_ms(now)
            .map(|ms| (ms / 1000).max(1))
            .unwrap_or(300);
        let summary = run_stale_poll_sweep(
            &self.pool,
            &self.evaluator,
            &self.receiving_coverage,
            self.cache.as_deref(),
            now,
            remaining_secs,
        )
        .await
        .map_err(|e| HandlerError::Failed(e.to_string()))?;

        Ok(JobExecutionResult {
            records_processed: u64::try_from(summary.monitors_evaluated).unwrap_or(u64::MAX),
            summary: format!(
                "{}: checked {} device(s), waiting={}, deduplicated={}, evaluated {} monitor(s)",
                spec.name,
                summary.devices_checked,
                summary.waiting_for_probe,
                summary.deduplicated,
                summary.monitors_evaluated,
            ),
        })
    }
}

/// Where SNMP traps are kept as logs: nowhere while this server takes no telemetry.
pub(super) fn snmp_trap_history(composition: &Composition) -> Option<SnmpTrapHistory> {
    let env = &composition.env;
    if crate::ingest::telemetry_ingestion_disabled(env) {
        return None;
    }
    let stores = &composition.datastores;
    crate::ingest::count_dropped_records(&stores.postgres);
    let filer = match composition.otlp_service() {
        Some(ingest) => NamedLogFiler::of(&ingest),
        None => NamedLogFiler::new(
            stores.postgres.clone(),
            stores.cache.clone(),
            stores.clickhouse.clone(),
            composition.database.config().encryption_secret,
            DashboardUrl::from_env(env),
        ),
    };
    Some(SnmpTrapHistory::new(stores.clickhouse.clone(), filer))
}

pub(super) struct MonitorRawIngestConsumers {
    pub(super) pool: PgPool,
    pub(super) clickhouse: ClickHouseClient,
    pub(super) snmp_trap_history: Option<SnmpTrapHistory>,
    pub(super) evaluator: PgMonitorEvaluator,
    pub(super) server_monitor_job: Arc<ServerMonitorIngestJob>,
    pub(super) incoming_email_job: Arc<IncomingEmailIngestJob>,
}

/// Registers all 7 `ou-monitor`-backed raw ingest queue consumers under `QueueName::MonitorIngest`:
/// `server-monitor-ingest`, `incoming-email`, `probe-monitor-test`, `probe-snmp-trap-list`,
/// `probe-snmp-trap`, `probe-network-device-poll`, and `probe-network-device-poll-batch`
/// (`#14020`, `#14428`).
pub(super) fn register_monitor_raw_ingest_consumers(
    runtime: &WorkerRuntime,
    consumers: MonitorRawIngestConsumers,
) {
    let MonitorRawIngestConsumers {
        pool,
        clickhouse,
        snmp_trap_history,
        evaluator,
        server_monitor_job,
        incoming_email_job,
    } = consumers;
    let dict = runtime.dictionary();
    let timeout_ms =
        u64::try_from(QueueName::MonitorIngest.policy().lock_duration.as_millis()).ok();

    let raw_server_handler: Arc<dyn WorkerJobHandler> = Arc::new(RawServerMonitorIngestConsumer {
        inner: server_monitor_job,
    });
    dict.register_handler("raw:server-monitor-ingest", timeout_ms, raw_server_handler);
    runtime.also_work_raw_queue(
        "server-monitor-ingest",
        QueueName::MonitorIngest,
        "raw:server-monitor-ingest",
    );

    let raw_email_handler: Arc<dyn WorkerJobHandler> = Arc::new(RawIncomingEmailConsumer {
        inner: incoming_email_job,
    });
    dict.register_handler("incoming-email", timeout_ms, raw_email_handler);
    runtime.also_work_raw_queue("incoming-email", QueueName::MonitorIngest, "incoming-email");

    let monitor_test_handler: Arc<dyn WorkerJobHandler> = Arc::new(ProbeMonitorTestConsumer {
        pool: pool.clone(),
        evaluator: evaluator.clone(),
    });
    dict.register_handler("probe-monitor-test", timeout_ms, monitor_test_handler);
    runtime.also_work_raw_queue(
        "probe-monitor-test",
        QueueName::MonitorIngest,
        "probe-monitor-test",
    );

    WaitingSnmpTraps::new(pool.clone(), snmp_trap_history, evaluator.clone()).register(runtime);

    let device_poll_handler: Arc<dyn WorkerJobHandler> = Arc::new(ProbeNetworkDevicePollConsumer {
        pool: pool.clone(),
        clickhouse: clickhouse.clone(),
        evaluator: evaluator.clone(),
        is_batch: false,
    });
    dict.register_handler("probe-network-device-poll", timeout_ms, device_poll_handler);
    runtime.also_work_raw_queue(
        "probe-network-device-poll",
        QueueName::MonitorIngest,
        "probe-network-device-poll",
    );

    let device_poll_batch_handler: Arc<dyn WorkerJobHandler> =
        Arc::new(ProbeNetworkDevicePollConsumer {
            pool,
            clickhouse,
            evaluator,
            is_batch: true,
        });
    dict.register_handler(
        "probe-network-device-poll-batch",
        timeout_ms,
        device_poll_batch_handler,
    );
    runtime.also_work_raw_queue(
        "probe-network-device-poll-batch",
        QueueName::MonitorIngest,
        "probe-network-device-poll-batch",
    );
}

#[derive(Debug)]
struct RawServerMonitorIngestConsumer {
    inner: Arc<ServerMonitorIngestJob>,
}

#[async_trait]
impl WorkerJobHandler for RawServerMonitorIngestConsumer {
    async fn run(&self, ctx: WorkerJobContext) -> Result<(), HandlerError> {
        let data = ctx.payload.get("data").unwrap_or(&ctx.payload);
        match self.inner.apply(data).await {
            Ok(_) | Err(IngestError::Dropped(_)) => Ok(()),
            Err(IngestError::Retry(err)) => Err(HandlerError::Failed(err)),
        }
    }
}

/// Works the emails that an earlier build of this server queued, which say to which address each
/// went (`localPart`).
#[derive(Debug)]
struct RawIncomingEmailConsumer {
    inner: Arc<IncomingEmailIngestJob>,
}

#[async_trait]
impl WorkerJobHandler for RawIncomingEmailConsumer {
    async fn run(&self, ctx: WorkerJobContext) -> Result<(), HandlerError> {
        let mut data = ctx.payload.get("data").unwrap_or(&ctx.payload).clone();
        let local_part = data.get("localPart").and_then(Value::as_str);
        if let Some(name) = local_part.map(|name| name.trim().to_lowercase()) {
            let (field, value) = match name.strip_prefix("monitor-") {
                Some(key) => ("secretKey", key),
                None => ("customLocalPart", name.as_str()),
            };
            data[field] = json!(value);
        }
        if let Err(IngestError::Retry(error)) = self.inner.apply(&data).await {
            return Err(HandlerError::Failed(error));
        }
        Ok(())
    }
}

struct ProbeNetworkDevicePollConsumer {
    pool: PgPool,
    clickhouse: ClickHouseClient,
    evaluator: PgMonitorEvaluator,
    is_batch: bool,
}

impl std::fmt::Debug for ProbeNetworkDevicePollConsumer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProbeNetworkDevicePollConsumer")
            .field("is_batch", &self.is_batch)
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl WorkerJobHandler for ProbeNetworkDevicePollConsumer {
    async fn run(&self, ctx: WorkerJobContext) -> Result<(), HandlerError> {
        let body = ctx.payload.get("data").unwrap_or(&ctx.payload);
        let Some(probe_id) = body
            .get("probeId")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
        else {
            return Ok(());
        };
        let received_at = Utc::now();
        if self.is_batch {
            if let Some(items) = body.get("responses").and_then(Value::as_array) {
                for item in items {
                    process_network_device_poll(
                        &self.pool,
                        Some(&self.clickhouse),
                        &self.evaluator,
                        probe_id,
                        item.clone(),
                        received_at,
                    )
                    .await
                    .map_err(|e| HandlerError::Failed(e.to_string()))?;
                }
            }
            return Ok(());
        }
        let report = body.get("payload").unwrap_or(body);
        process_network_device_poll(
            &self.pool,
            Some(&self.clickhouse),
            &self.evaluator,
            probe_id,
            report.clone(),
            received_at,
        )
        .await
        .map_err(|e| HandlerError::Failed(e.to_string()))?;
        Ok(())
    }
}

/// How many waiting runs a server reads at a time (`#18853`).
const WAITING_RUNS_AT_A_TIME: i64 = 5_000;

/// How long after a failure a server looks for waiting runs again.
pub(super) const LOOKED_AGAIN_AFTER: Duration = Duration::from_secs(10);

/// How long the sleeping runs are left to servers of a Node.js release at most (`#18877`): less than
/// the ten minutes after which the clean-up gives up on a run that nobody woke.
pub(super) const LEFT_TO_NODE_AT_MOST: Duration = Duration::from_secs(8 * 60);

/// The runs that an active job on `QueueName::Workflow` starts or wakes.
const RUNS_WITH_A_JOB: &str = r#"SELECT COALESCE(payload->'data'->>'workflowLogId',
                payload->>'workflowLogId')
       FROM ou_jobs
       WHERE queue = 'Workflow' AND status IN ('queued', 'running')"#;

/// The next `$4` waiting runs behind run `$3`, due at `$2`, in the order they fall due. The job of
/// one that began to wait at `$1` or later comes from the server that put it to sleep.
const WAITING_RUNS: &str = r#"SELECT "_id", "workflowId", "resumeAt"
       FROM "WorkflowLog"
       WHERE "deletedAt" IS NULL
         AND "workflowStatus" = 'Waiting'
         AND "resumeData" IS NOT NULL
         AND "updatedAt" < $1
         AND ($3::uuid IS NULL
              OR (COALESCE("resumeAt", '-infinity'), "_id")
                 > (COALESCE($2::timestamptz, '-infinity'), $3))
       ORDER BY COALESCE("resumeAt", '-infinity'), "_id"
       LIMIT $4"#;

/// A waiting run's `_id`, `workflowId` and `resumeAt`.
type WaitingRun = (Uuid, Uuid, Option<DateTime<Utc>>);

/// Enqueues a continuation job at `resumeAt` for every sleeping `WorkflowLog` row
/// (`workflowStatus = 'Waiting'`) that carries persisted `resumeData` but has no active
/// `Workflow:Run` job on `QueueName::Workflow` (for example after a Node BullMQ → Rust cutover or
/// crash, `#14396`): page after page in the order they wake, up to the last one (`#18853`).
/// Answers how many.
///
/// The jobs are read once, and compared here: PostgreSQL knows little of a table as new as
/// `ou_jobs`, and may compare every run with every job.
pub async fn requeue_waiting_workflows_on_boot(
    pool: &PgPool,
    queue: &PgQueueBackend,
) -> Result<u64, String> {
    let now = queue
        .now()
        .await
        .map_err(|err| format!("reading the queue's time: {err}"))?;
    let with_a_job: HashSet<Uuid> = sqlx::query_scalar::<_, Option<String>>(RUNS_WITH_A_JOB)
        .fetch_all(pool)
        .await
        .map_err(|err| format!("querying the jobs of workflow runs: {err}"))?
        .into_iter()
        .filter_map(|log_id| log_id?.parse().ok())
        .collect();
    let mut enqueued = 0u64;
    let mut last: Option<WaitingRun> = None;
    loop {
        let page: Vec<WaitingRun> = sqlx::query_as(WAITING_RUNS)
            .bind(now)
            .bind(last.and_then(|(_, _, resume_at)| resume_at))
            .bind(last.map(|(log_id, _, _)| log_id))
            .bind(WAITING_RUNS_AT_A_TIME)
            .fetch_all(pool)
            .await
            .map_err(|err| format!("querying Waiting workflows: {err}"))?;
        last = page.last().copied();
        if last.is_none() {
            break;
        }
        let jobs: Vec<EnqueueJob> = page
            .into_iter()
            .filter(|(log_id, _, _)| !with_a_job.contains(log_id))
            .map(resume_job)
            .collect();
        enqueued += queue
            .enqueue_all(&jobs)
            .await
            .map_err(|err| format!("enqueuing Waiting workflows: {err}"))?;
    }
    if enqueued > 0 {
        tracing::info!(
            enqueued,
            "recovered sleeping (Waiting) workflows into PostgreSQL Workflow queue on boot"
        );
    }
    Ok(enqueued)
}

/// The job that goes on with a waiting run at its `resumeAt`, or at once when that is over.
fn resume_job((log_id, workflow_id, resume_at): WaitingRun) -> EnqueueJob {
    let payload = json!({
        "jobName": "Workflow:Run",
        "data": {
            "workflowId": workflow_id.to_string(),
            "workflowLogId": log_id.to_string(),
            "isResume": true,
        }
    });
    let mut job = EnqueueJob::new(QueueName::Workflow.as_str(), payload);
    job.idempotency_key = Some(format!("boot-resume-{log_id}"));
    job.delay = resume_at
        .and_then(|at| (at - Utc::now()).to_std().ok())
        .unwrap_or(Duration::ZERO);
    job
}

/// Has the sleeping workflow runs without a job go on ([`requeue_waiting_workflows_on_boot`]),
/// until `stopped`. After a failure it looks for them again every `again_after`, until each has its
/// job.
///
/// Servers of a Node.js release that still run beside this one wake what sleeps by their own queue,
/// and a run with a job in both could do its remaining steps twice. So it looks as soon as
/// `node_has_stopped`, which answers whether there were any, and after `left_to_node` in any case.
/// Those that go on then put more runs to sleep, for which it looks once more when they have
/// stopped.
pub(super) async fn recover_waiting_workflows(
    pool: PgPool,
    queue: Arc<PgQueueBackend>,
    again_after: Duration,
    left_to_node: Duration,
    node_has_stopped: impl Future<Output = bool>,
    stopped: impl Future<Output = ()>,
) {
    let looks = async {
        let mut node_has_stopped = std::pin::pin!(node_has_stopped);
        let left = tokio::time::timeout(left_to_node, &mut node_has_stopped).await;
        look_for_waiting_workflows(&pool, &queue, again_after).await;
        if left.is_err() && node_has_stopped.await {
            look_for_waiting_workflows(&pool, &queue, again_after).await;
        }
    };
    tokio::select! {
        () = looks => {}
        () = stopped => {}
    }
}

async fn look_for_waiting_workflows(pool: &PgPool, queue: &PgQueueBackend, again_after: Duration) {
    while let Err(error) = requeue_waiting_workflows_on_boot(pool, queue).await {
        tracing::error!(
            %error,
            "not every sleeping workflow run without a job could be given one; it is tried again"
        );
        tokio::time::sleep(again_after).await;
    }
}

/// Registers Wave 4 live domain job executors overriding base placeholders on
/// `executors` (workspace messaging summaries/groups/reactions,
/// video-call OAuth keepalive + transcript polling, and ACME SSL issuance/renewal).
pub(super) fn register_wave4_executors(
    executors: &mut DomainExecutorRegistry,
    pool: PgPool,
    env: EnvSource,
    transcripts: CallTranscripts,
) {
    // 1. The network jobs - alert policies, site rollups, discovery - are
    // `ou_domain_core::infra_jobs`'s.

    // 2. Video call sign-ins kept alive (#14449), and incidents' call transcripts (#14510).
    let video_call_executor: Arc<dyn DomainJobExecutor> = Arc::new(VideoCallJobExecutor {
        pool,
        env,
        transcripts,
    });
    for job_name in [
        "VideoCall:KeepVideoCallSignInsAlive",
        "VideoCall:GetIncidentCallTranscripts",
        "VideoCall:DeleteTranscriptsOfRemovedSignIns",
    ] {
        executors.register_job(job_name, Arc::clone(&video_call_executor));
    }
}

/// The video call jobs: the sign-ins kept alive, and the incidents' calls' transcripts got and
/// taken back ([`CallTranscripts`]).
#[derive(Debug)]
struct VideoCallJobExecutor {
    pool: PgPool,
    env: EnvSource,
    transcripts: CallTranscripts,
}

#[async_trait]
impl DomainJobExecutor for VideoCallJobExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        if ctx.deadline.has_passed() {
            return Ok(JobExecutionResult {
                records_processed: 0,
                summary: format!("{} skipped: deadline exceeded", spec.name),
            });
        }
        let has_time_left = || !ctx.deadline.has_passed();
        let failed = |error: DomainError| HandlerError::Failed(error.to_string());
        let records_processed = match spec.name {
            "VideoCall:KeepVideoCallSignInsAlive" => {
                const KEEP_ALIVE_IDLE_DAYS: i64 = 7;
                crate::call_transcripts::video_call_sign_ins(&self.env)
                    .keep_sign_ins_alive(&self.pool, KEEP_ALIVE_IDLE_DAYS, Utc::now())
                    .await
                    .map_err(HandlerError::Failed)?
            }
            "VideoCall:GetIncidentCallTranscripts" => {
                let asked = self
                    .transcripts
                    .fetch_due(Utc::now(), has_time_left)
                    .await
                    .map_err(failed)?;
                asked.len() as u64
            }
            "VideoCall:DeleteTranscriptsOfRemovedSignIns" => self
                .transcripts
                .remove_for_removed_sign_ins(has_time_left)
                .await
                .map_err(failed)?,
            other => {
                return Err(HandlerError::Failed(format!(
                    "Unexpected video call job '{other}'"
                )));
            }
        };
        Ok(JobExecutionResult {
            records_processed,
            summary: format!("{} processed {records_processed} items", spec.name),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core_domain;
    use crate::database::AppDatabase;
    use crate::datastores::Datastores;
    use crate::edition::decide;
    use ou_ai::billing::{AiBilling, RechargeGuard};
    use ou_ai::daily_usage::AiDailyUsageCounter;
    use ou_ai::llm::LLMClient;
    use ou_ai::store::pg::PgAiStore;
    use ou_ai::usage::AiUsage;
    use ou_ai::{AiService, LlmCompletionBackend};
    use ou_base_api::InMemoryAuthResolver;
    use ou_cache::LocalCacheBackend;
    use ou_config::AppConfig;
    use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
    use ou_monitor::evaluator::CoreStatusWriter;
    use ou_monitor::monitor_keys::{KeySecrets, MonitorKeys};
    use ou_monitor::records::MonitorRecords;
    use ou_workers::catalog::{JobDomain, JobKind};
    use ou_workers::execution::{DeadlineReason, JobDeadline};

    fn spec(name: &'static str) -> &'static JobSpec {
        Box::leak(Box::new(JobSpec {
            name,
            domain: JobDomain::Monitor,
            kind: JobKind::OneOff,
            queue: QueueName::Worker,
            timeout_ms: 60_000,
            allow_overlap: false,
            is_enterprise: false,
        }))
    }

    #[tokio::test]
    async fn monitor_consumers_stale_poll_and_video_call_executors_run_against_pg(
    ) -> Result<(), Box<dyn std::error::Error>> {
        crate::test_logged();
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let url = url::Url::parse(db.url())?;
        let env = EnvSource::from_pairs([
            ("DATABASE_HOST", url.host_str().unwrap_or("127.0.0.1")),
            ("DATABASE_PORT", &url.port().unwrap_or(5432).to_string()),
            ("DATABASE_USERNAME", url.username()),
            ("DATABASE_PASSWORD", url.password().unwrap_or_default()),
            ("DATABASE_NAME", url.path().trim_start_matches('/')),
            ("CLICKHOUSE_HOST", "127.0.0.1"),
            ("CLICKHOUSE_PORT", "58123"),
            ("CLICKHOUSE_USER", "default"),
            ("CLICKHOUSE_PASSWORD", "password"),
            ("BLOB_STORE_BACKEND", "memory"),
        ]);
        let ds = Datastores::connect(&env, Duration::from_secs(5)).await?;
        let app_db = AppDatabase::new(&env, &ds)?;
        let cfg = AppConfig::from_env(&env, None, None)?;
        let edition = decide(&env, None)?;
        let core = core_domain::state(
            &cfg,
            &env,
            &ds,
            &app_db,
            &edition,
            Arc::new(InMemoryAuthResolver::new("s")),
            ds.app_cache(),
        );
        let monitor_keys = MonitorKeys::new(pool.clone(), KeySecrets::new("test-secret", None));
        let evaluator = PgMonitorEvaluator::new(
            pool.clone(),
            Arc::new(CoreStatusWriter::new(core)),
            MonitorRecords::new(pool.clone(), app_db.service(), &env),
            ds.distributed_lock(),
        );

        let expired_deadline = JobDeadline::with_timeout(Duration::from_secs(1));
        expired_deadline.end(DeadlineReason::Timeout("test".to_string()));
        let expired_ctx =
            WorkerJobContext::new("test", QueueName::Worker, json!({}), expired_deadline);
        let live_ctx = WorkerJobContext::new(
            "test",
            QueueName::Worker,
            json!({}),
            JobDeadline::with_timeout(Duration::from_secs(30)),
        );

        // 1. NetworkDeviceStalePollsExecutor (deadline passed + live sweep)
        let stale_exec = NetworkDeviceStalePollsExecutor {
            pool: pool.clone(),
            evaluator: evaluator.clone(),
            receiving_coverage: ReceivingCoverage::new(pool.clone()),
            cache: Some(ds.cache_backend()),
        };
        assert!(format!("{stale_exec:?}").contains("NetworkDeviceStalePollsExecutor"));
        let r_exp = stale_exec
            .execute(spec("NetworkDeviceMonitor:CheckStalePolls"), &expired_ctx)
            .await?;
        assert!(r_exp.summary.contains("deadline passed"));
        let r_live = stale_exec
            .execute(spec("NetworkDeviceMonitor:CheckStalePolls"), &live_ctx)
            .await?;
        assert_eq!(r_live.records_processed, 0);

        // 2. RawServerMonitorIngestConsumer (dropped bad payload -> Ok)
        let srv_consumer = RawServerMonitorIngestConsumer {
            inner: Arc::new(ServerMonitorIngestJob::new(
                evaluator.clone(),
                monitor_keys.clone(),
            )),
        };
        srv_consumer.run(live_ctx.clone()).await?;

        // 3. RawIncomingEmailConsumer: a monitor with a custom address and one without
        let project_id = Uuid::new_v4();
        let ms_id = Uuid::new_v4();
        let mon_id = Uuid::new_v4();
        let probe_id = Uuid::new_v4();
        let test_id = Uuid::new_v4();
        sqlx::query(r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Mon Cons', 'mon-cons')"#)
            .bind(project_id).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState") VALUES ($1, 1, $2, 'Up', 'mc-up', '#22c55e', 1, true)"#)
            .bind(ms_id).bind(project_id).execute(&pool).await?;
        let key_only_id = Uuid::new_v4();
        let (named_key, only_key) = (Uuid::new_v4(), Uuid::new_v4());
        for (id, key, name) in [
            (mon_id, named_key, Some("alerts-inbox")),
            (key_only_id, only_key, None),
        ] {
            sqlx::query(
                r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "incomingEmailSecretKey", "incomingEmailCustomLocalPart")
                   VALUES ($1, 1, $2, 'Email Mon', $1::text, 'Incoming Email', $3, $4, $5)"#,
            )
            .bind(id).bind(project_id).bind(ms_id).bind(key.to_string()).bind(name)
            .execute(&pool).await?;
        }

        let email_consumer = RawIncomingEmailConsumer {
            inner: Arc::new(
                IncomingEmailIngestJob::new(evaluator.clone(), monitor_keys)
                    .with_inbound_domain(Some("in.example.com".to_string())),
            ),
        };
        // Each job of the queue with the subject of the email that its monitor then holds, and
        // none for a job that reaches no monitor.
        for (monitor, job, subject) in [
            (mon_id, json!({}), None),
            (mon_id, json!({ "secretKey": "unknown-key" }), None),
            (mon_id, json!({ "localPart": "unknown-box" }), None),
            // The generated address no longer works once the monitor has a name of its own.
            (
                mon_id,
                json!({ "localPart": format!("monitor-{named_key}") }),
                None,
            ),
            (
                mon_id,
                json!({ "localPart": "ALERTS-INBOX", "emailSubject": "Ping" }),
                Some("Ping"),
            ),
            (
                key_only_id,
                json!({ "localPart": format!("monitor-{only_key}"), "emailSubject": "Key ping" }),
                Some("Key ping"),
            ),
        ] {
            let mut data = json!({
                "emailFrom": "bot@example.com",
                "emailTo": format!("monitor-{only_key}@in.example.com"),
                "emailBody": "ok",
                "receivedAt": Utc::now().to_rfc3339(),
            });
            if let (Some(data), Some(job)) = (data.as_object_mut(), job.as_object()) {
                data.extend(job.clone());
            }
            email_consumer
                .run(WorkerJobContext::new(
                    "incoming-email",
                    QueueName::MonitorIngest,
                    data,
                    JobDeadline::with_timeout(Duration::from_secs(10)),
                ))
                .await?;
            let held: Option<Value> = sqlx::query_scalar(
                r#"SELECT "incomingEmailMonitorRequest" FROM "Monitor" WHERE "_id" = $1"#,
            )
            .bind(monitor)
            .fetch_one(&pool)
            .await?;
            let held_subject = held
                .as_ref()
                .and_then(|email| email["emailSubject"].as_str());
            assert_eq!(held_subject, subject, "{job}");
            assert!(
                !format!("{held:?}").contains(&only_key.to_string()),
                "{held:?}"
            );
        }

        // 4. ProbeMonitorTestConsumer: missing IDs + real MonitorTest row update
        sqlx::query(r#"INSERT INTO "Probe" ("_id", "version", "projectId", "name", "slug", "key", "probeVersion") VALUES ($1, 1, $2, 'P1', 'p1', 'pk-1', '1.0.0')"#)
            .bind(probe_id).bind(project_id).execute(&pool).await?;
        sqlx::query(
            r#"INSERT INTO "MonitorTest" ("_id", "version", "projectId", "probeId", "monitorId", "monitorType", "monitorSteps", "isInQueue")
               VALUES ($1, 1, $2, $3, $4, 'Website', '{}'::jsonb, true)"#,
        )
        .bind(test_id).bind(project_id).bind(probe_id).bind(mon_id).execute(&pool).await?;

        let test_consumer = ProbeMonitorTestConsumer {
            pool: pool.clone(),
            evaluator: evaluator.clone(),
        };
        assert!(format!("{test_consumer:?}").contains("ProbeMonitorTestConsumer"));
        test_consumer.run(live_ctx.clone()).await?;
        test_consumer
            .run(WorkerJobContext::new(
                "probe-monitor-test",
                QueueName::MonitorIngest,
                json!({
                    "probeId": probe_id.to_string(),
                    "testId": test_id.to_string(),
                    "payload": {
                        "probeMonitorResponse": {
                            "monitorStepId": "step-1",
                            "probeKey": "should-be-stripped",
                            "isOnline": true
                        }
                    }
                }),
                JobDeadline::with_timeout(Duration::from_secs(10)),
            ))
            .await?;
        let in_queue: bool =
            sqlx::query_scalar(r#"SELECT "isInQueue" FROM "MonitorTest" WHERE "_id" = $1"#)
                .bind(test_id)
                .fetch_one(&pool)
                .await?;
        assert!(!in_queue);

        // 5. ProbeNetworkDevicePollConsumer (single & batch)
        let poll_single = ProbeNetworkDevicePollConsumer {
            pool: pool.clone(),
            clickhouse: ds.clickhouse.clone(),
            evaluator: evaluator.clone(),
            is_batch: false,
        };
        assert!(format!("{poll_single:?}").contains("is_batch: false"));
        poll_single.run(live_ctx.clone()).await?;
        let _ = poll_single
            .run(WorkerJobContext::new(
                "probe-network-device-poll",
                QueueName::MonitorIngest,
                json!({ "probeId": probe_id.to_string(), "payload": {} }),
                JobDeadline::with_timeout(Duration::from_secs(10)),
            ))
            .await;

        let poll_batch = ProbeNetworkDevicePollConsumer {
            pool: pool.clone(),
            clickhouse: ds.clickhouse.clone(),
            evaluator,
            is_batch: true,
        };
        poll_batch
            .run(WorkerJobContext::new(
                "probe-network-device-poll-batch",
                QueueName::MonitorIngest,
                json!({ "probeId": probe_id.to_string(), "responses": [] }),
                JobDeadline::with_timeout(Duration::from_secs(10)),
            ))
            .await?;

        // 6. VideoCallJobExecutor: deadline passed + all 3 jobs + unexpected job
        let dummy_svc = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let local = Arc::new(LocalCacheBackend::new(32));
        let store = Arc::new(PgAiStore::new(pool.clone(), Arc::clone(&dummy_svc)));
        let usage = AiUsage::new(
            store.clone(),
            store.clone(),
            store.clone(),
            AiDailyUsageCounter::without_valkey(),
            false,
        );
        let billing = AiBilling::new(
            store.clone(),
            RechargeGuard::new(local.clone(), local),
            false,
            None,
        );
        let llm: Arc<dyn LlmCompletionBackend> = Arc::new(LLMClient::new());
        let ai_service = Arc::new(AiService::new(
            store.clone(),
            store.clone(),
            store,
            usage,
            billing,
            llm,
        ));
        let transcripts = crate::call_transcripts::call_transcripts(
            &pool,
            &dummy_svc,
            &env,
            ai_service,
            Arc::new(ou_db_pg::NotPortedWorkspaceMessaging),
        );
        let vc_exec = VideoCallJobExecutor {
            pool: pool.clone(),
            env,
            transcripts,
        };
        assert!(vc_exec
            .execute(spec("VideoCall:KeepVideoCallSignInsAlive"), &expired_ctx)
            .await?
            .summary
            .contains("deadline exceeded"));
        for job_name in [
            "VideoCall:KeepVideoCallSignInsAlive",
            "VideoCall:GetIncidentCallTranscripts",
            "VideoCall:DeleteTranscriptsOfRemovedSignIns",
        ] {
            let res = vc_exec.execute(spec(job_name), &live_ctx).await?;
            assert_eq!(res.records_processed, 0);
        }
        assert!(vc_exec
            .execute(spec("VideoCall:Bogus"), &live_ctx)
            .await
            .is_err());
        ds.postgres.close().await;
        pool.close().await;
        Ok(())
    }
}

#[cfg(test)]
#[path = "monitor_and_video_error_tests.rs"]
mod monitor_and_video_error_tests;
