//! Monitor raw ingest consumers, probe test/SNMP/network-device consumers, waiting workflow recovery, and video call executors.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_cache::CacheBackend;
use ou_config::EnvSource;
use ou_db_ch::ClickHouseClient;
use ou_domain_incidents::call_transcripts::CallTranscripts;
use ou_domain_incidents::state::DomainError;
use ou_jobs::EnqueueJob;
use ou_monitor::evaluator::PgMonitorEvaluator;
use ou_monitor::ingest_jobs::IngestJob;
use ou_monitor::monitor_keys::{KeySecrets, MonitorKeyColumn, MonitorKeys, PresentedKey};
use ou_monitor::network_device_stale::run_stale_poll_sweep;
use ou_monitor::network_device_walk::process_network_device_poll;
use ou_monitor::receiving_coverage::ReceivingCoverage;
use ou_monitor::snmp_trap_routing::process_snmp_trap;
use ou_monitor::telemetry_monitor::{IncomingEmailIngestJob, ServerMonitorIngestJob};
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext, WorkerJobHandler};
use ou_workers::queues::QueueName;
use ou_workers::{PgQueueBackend, WorkerQueueBackend, WorkerRuntime};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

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

pub(super) struct MonitorRawIngestConsumers {
    pub(super) pool: PgPool,
    pub(super) clickhouse: ClickHouseClient,
    pub(super) evaluator: PgMonitorEvaluator,
    pub(super) monitor_keys: MonitorKeys,
    pub(super) key_secrets: KeySecrets,
    pub(super) server_monitor_job: Arc<ServerMonitorIngestJob>,
    pub(super) incoming_email_job: Arc<IncomingEmailIngestJob>,
}

/// Registers all 6 `ou-monitor`-backed raw ingest queue consumers under `QueueName::MonitorIngest`:
/// `server-monitor-ingest`, `incoming-email`, `probe-monitor-test`, `probe-snmp-trap`,
/// `probe-network-device-poll`, and `probe-network-device-poll-batch` (`#14020`, `#14428`).
pub(super) fn register_monitor_raw_ingest_consumers(
    runtime: &WorkerRuntime,
    consumers: MonitorRawIngestConsumers,
) {
    let MonitorRawIngestConsumers {
        pool,
        clickhouse,
        evaluator,
        monitor_keys,
        key_secrets,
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
        pool: pool.clone(),
        evaluator: evaluator.clone(),
        monitor_keys,
        key_secrets,
        fallback_job: incoming_email_job,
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

    let snmp_trap_handler: Arc<dyn WorkerJobHandler> = Arc::new(ProbeSnmpTrapConsumer {
        pool: pool.clone(),
        clickhouse: clickhouse.clone(),
        evaluator: evaluator.clone(),
    });
    dict.register_handler("probe-snmp-trap", timeout_ms, snmp_trap_handler);
    runtime.also_work_raw_queue(
        "probe-snmp-trap",
        QueueName::MonitorIngest,
        "probe-snmp-trap",
    );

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
            Ok(_) | Err(ou_monitor::ingest_jobs::IngestError::Dropped(_)) => Ok(()),
            Err(ou_monitor::ingest_jobs::IngestError::Retry(err)) => Err(HandlerError::Failed(err)),
        }
    }
}

struct RawIncomingEmailConsumer {
    pool: PgPool,
    evaluator: PgMonitorEvaluator,
    monitor_keys: MonitorKeys,
    key_secrets: KeySecrets,
    fallback_job: Arc<IncomingEmailIngestJob>,
}

impl std::fmt::Debug for RawIncomingEmailConsumer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RawIncomingEmailConsumer")
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl WorkerJobHandler for RawIncomingEmailConsumer {
    async fn run(&self, ctx: WorkerJobContext) -> Result<(), HandlerError> {
        let data = ctx.payload.get("data").unwrap_or(&ctx.payload);
        // If `secretKey` is already present, delegate directly to IncomingEmailIngestJob.
        if data
            .get("secretKey")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty())
        {
            return match self.fallback_job.apply(data).await {
                Ok(_) | Err(ou_monitor::ingest_jobs::IngestError::Dropped(_)) => Ok(()),
                Err(ou_monitor::ingest_jobs::IngestError::Retry(err)) => {
                    Err(HandlerError::Failed(err))
                }
            };
        }

        let Some(local_part) = data
            .get("localPart")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
        else {
            return Ok(());
        };
        let now = Utc::now();

        // 1. Custom local-part incoming email monitor (`LOWER("incomingEmailCustomLocalPart")`).
        let custom_monitor: Option<(Uuid, Uuid)> = sqlx::query_as(
            r#"SELECT "_id", "projectId"
               FROM "Monitor"
               WHERE LOWER("incomingEmailCustomLocalPart") = $1
                 AND "monitorType" = 'Incoming Email'
                 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(&local_part)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| HandlerError::Failed(e.to_string()))?;

        let resolved: Option<(Uuid, Uuid, Option<String>)> = if let Some((mid, pid)) =
            custom_monitor
        {
            Some((mid, pid, None))
        } else if let Some(secret_key) = local_part.strip_prefix("monitor-") {
            if let Some(found) = self
                .monitor_keys
                .find_monitor(
                    MonitorKeyColumn::IncomingEmail,
                    secret_key,
                    "Incoming Email",
                )
                .await
                .map_err(|e| HandlerError::Failed(e.to_string()))?
            {
                // Match Node: ignore `monitor-<key>` once the monitor switches to a custom local part.
                let has_custom: bool = sqlx::query_scalar(
                    r#"SELECT NULLIF(TRIM(COALESCE("incomingEmailCustomLocalPart", '')), '') IS NOT NULL
                       FROM "Monitor" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(found.monitor_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(|e| HandlerError::Failed(e.to_string()))?
                .unwrap_or(false);
                if has_custom {
                    None
                } else {
                    Some((
                        found.monitor_id,
                        found.project_id,
                        Some(secret_key.to_string()),
                    ))
                }
            } else {
                None
            }
        } else {
            None
        };

        let Some((monitor_id, project_id, presented_secret)) = resolved else {
            return Ok(());
        };

        let received_at = data
            .get("receivedAt")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map_or(now, |dt| dt.with_timezone(&Utc));

        let mut payload = json!({
            "monitorId": monitor_id.to_string(),
            "projectId": project_id.to_string(),
            "emailFrom": data.get("emailFrom").and_then(Value::as_str).unwrap_or_default(),
            "emailTo": data.get("emailTo").and_then(Value::as_str).unwrap_or_default(),
            "emailSubject": data.get("emailSubject").and_then(Value::as_str).unwrap_or_default(),
            "emailBody": data.get("emailBody").and_then(Value::as_str).unwrap_or_default(),
            "emailReceivedAt": received_at.to_rfc3339(),
            "checkedAt": now.to_rfc3339(),
            "onlyCheckForIncomingEmailReceivedAt": false,
        });
        if let Some(obj) = payload.as_object_mut() {
            for field in ["emailHeaders", "attachments", "emailBodyHtml"] {
                if let Some(value) = data.get(field).filter(|v| !v.is_null()) {
                    obj.insert(field.to_string(), value.clone());
                }
            }
        }
        let presented = presented_secret.as_deref().map(|key| PresentedKey {
            column: MonitorKeyColumn::IncomingEmail,
            key,
            secrets: &self.key_secrets,
        });
        self.evaluator
            .evaluate_incoming_email(&payload, presented, now)
            .await
            .map_err(|err| {
                tracing::warn!(%monitor_id, error = %err, "raw incoming-email evaluation failed");
                HandlerError::Failed(format!("raw incoming-email evaluation failed: {err}"))
            })?;
        Ok(())
    }
}

struct ProbeMonitorTestConsumer {
    pool: PgPool,
    evaluator: PgMonitorEvaluator,
}

impl std::fmt::Debug for ProbeMonitorTestConsumer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProbeMonitorTestConsumer")
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl WorkerJobHandler for ProbeMonitorTestConsumer {
    async fn run(&self, ctx: WorkerJobContext) -> Result<(), HandlerError> {
        let body = ctx.payload.get("data").unwrap_or(&ctx.payload);
        let Some(probe_id) = body
            .get("probeId")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
        else {
            return Ok(());
        };
        let Some(test_id) = body
            .get("testId")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
        else {
            return Ok(());
        };
        let now = Utc::now();
        let payload = body.get("payload").unwrap_or(body);
        let mut response = payload
            .get("probeMonitorResponse")
            .cloned()
            .unwrap_or_else(|| payload.clone());
        if let Some(obj) = response.as_object_mut() {
            obj.remove("probeKey");
            obj.entry("monitoredAt".to_string())
                .or_insert_with(|| json!(now.to_rfc3339()));
        }
        let step_id = response
            .get("monitorStepId")
            .and_then(Value::as_str)
            .unwrap_or("default")
            .to_string();

        if let Some(test_row) = sqlx::query(
            r#"SELECT "projectId", "monitorId", "monitorType", "monitorSteps"
               FROM "MonitorTest"
               WHERE "_id" = $1
                 AND "probeId" = $2
                 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(test_id)
        .bind(probe_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| HandlerError::Failed(e.to_string()))?
        {
            let project_id: Option<Uuid> = test_row.try_get("projectId").ok();
            let monitor_id: Option<Uuid> = test_row.try_get("monitorId").ok().flatten();
            let monitor_type: Option<String> = test_row.try_get("monitorType").ok().flatten();
            let monitor_steps: Option<Value> = test_row.try_get("monitorSteps").ok().flatten();
            // What the check carries of the secrets it ran with is hidden before its criteria
            // read it or its result is kept (`MonitorCheckSecretValues.hideInMonitorTestCheck`).
            if let (Some(project_id), Some(monitor_steps)) = (project_id, monitor_steps.as_ref()) {
                response = self
                    .evaluator
                    .hide_monitor_test_secret_values(
                        project_id,
                        monitor_id,
                        monitor_steps,
                        &response,
                    )
                    .await
                    .map_err(|e| HandlerError::Failed(e.to_string()))?;
            }
            if let (Some(project_id), Some(monitor_type), Some(monitor_steps)) = (
                project_id,
                monitor_type.filter(|t| !t.trim().is_empty()),
                monitor_steps.filter(|s| !s.is_null()),
            ) {
                match self
                    .evaluator
                    .evaluate_monitor_test_response(
                        project_id,
                        monitor_id.unwrap_or(test_id),
                        &monitor_type,
                        &monitor_steps,
                        Some(&step_id),
                        &response,
                        now,
                    )
                    .await
                {
                    Ok(eval) => {
                        if let (Some(resp_obj), Some(eval_obj)) =
                            (response.as_object_mut(), eval.as_object())
                        {
                            for key in [
                                "criteriaMetId",
                                "rootCause",
                                "monitorStatusId",
                                "perSeriesMode",
                                "evaluationSummary",
                            ] {
                                if let Some(val) = eval_obj.get(key) {
                                    resp_obj.insert(key.to_string(), val.clone());
                                }
                            }
                        }
                    }
                    Err(err) => {
                        tracing::warn!(
                            %test_id,
                            error = %err,
                            "MonitorTest criteria evaluation failed; persisting raw probe response"
                        );
                    }
                }
            }
        }

        let step_patch = json!({ step_id: response });

        sqlx::query(
            r#"UPDATE "MonitorTest"
               SET "monitorStepProbeResponse" = COALESCE("monitorStepProbeResponse", '{}'::jsonb) || $2::jsonb,
                   "isInQueue" = FALSE,
                   "testedAt" = NOW(),
                   "updatedAt" = NOW(),
                   "version" = "version" + 1
               WHERE "_id" = $1
                 AND "probeId" = $3
                 AND "deletedAt" IS NULL"#,
        )
        .bind(test_id)
        .bind(&step_patch)
        .bind(probe_id)
        .execute(&self.pool)
        .await
        .map_err(|e| HandlerError::Failed(e.to_string()))?;
        Ok(())
    }
}

struct ProbeSnmpTrapConsumer {
    pool: PgPool,
    clickhouse: ClickHouseClient,
    evaluator: PgMonitorEvaluator,
}

impl std::fmt::Debug for ProbeSnmpTrapConsumer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProbeSnmpTrapConsumer")
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl WorkerJobHandler for ProbeSnmpTrapConsumer {
    async fn run(&self, ctx: WorkerJobContext) -> Result<(), HandlerError> {
        let body = ctx.payload.get("data").unwrap_or(&ctx.payload);
        let Some(probe_id) = body
            .get("probeId")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
        else {
            return Ok(());
        };
        let Some(trap) = body.get("snmpTrap").filter(|v| v.is_object()) else {
            return Ok(());
        };
        process_snmp_trap(
            &self.pool,
            Some(&self.clickhouse),
            &self.evaluator,
            probe_id,
            trap.clone(),
        )
        .await
        .map_err(|e| HandlerError::Failed(e.to_string()))?;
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
                        None,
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
            None,
        )
        .await
        .map_err(|e| HandlerError::Failed(e.to_string()))?;
        Ok(())
    }
}

/// Scans PostgreSQL for sleeping `WorkflowLog` rows (`workflowStatus = 'Waiting'`)
/// that carry persisted `resumeData` but have no active `Workflow:Run` job on
/// `QueueName::Workflow` (for example after a Node BullMQ → Rust cutover or crash)
/// and idempotently enqueues delayed continuation jobs at `resumeAt` (`#14396`).
pub async fn requeue_waiting_workflows_on_boot(
    pool: &PgPool,
    queue: &PgQueueBackend,
) -> Result<u64, String> {
    let rows = sqlx::query(
        r#"SELECT wl."_id", wl."workflowId", wl."resumeAt"
           FROM "WorkflowLog" AS wl
           WHERE wl."deletedAt" IS NULL
             AND wl."workflowStatus" = 'Waiting'
             AND wl."resumeData" IS NOT NULL
             AND NOT EXISTS (
                 SELECT 1 FROM ou_jobs AS j
                 WHERE j.queue = 'Workflow'
                   AND j.status IN ('queued', 'running')
                   AND (
                       j.payload->'data'->>'workflowLogId' = wl."_id"::text
                       OR j.payload->>'workflowLogId' = wl."_id"::text
                   )
             )
           ORDER BY wl."resumeAt" ASC NULLS FIRST
           LIMIT 5000"#,
    )
    .fetch_all(pool)
    .await
    .map_err(|err| format!("querying Waiting workflows on boot: {err}"))?;

    let now = Utc::now();
    let mut enqueued = 0u64;
    for row in rows {
        let log_id: Uuid = row
            .try_get("_id")
            .map_err(|err| format!("reading WorkflowLog._id: {err}"))?;
        let workflow_id: Uuid = row
            .try_get("workflowId")
            .map_err(|err| format!("reading WorkflowLog.workflowId: {err}"))?;
        let resume_at: Option<DateTime<Utc>> = row.try_get("resumeAt").ok().flatten();
        let delay = resume_at
            .and_then(|at| (at - now).to_std().ok())
            .unwrap_or(Duration::ZERO);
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
        job.delay = delay;
        if queue
            .enqueue(&job)
            .await
            .map_err(|err| format!("enqueuing boot resume for WorkflowLog {log_id}: {err}"))?
            .is_some()
        {
            enqueued += 1;
        }
    }
    if enqueued > 0 {
        tracing::info!(
            enqueued,
            "recovered sleeping (Waiting) workflows into PostgreSQL Workflow queue on boot"
        );
    }
    Ok(enqueued)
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
        let key_secrets = KeySecrets::new("test-secret", None);
        let monitor_keys = MonitorKeys::new(pool.clone(), key_secrets.clone());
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

        // 3. RawIncomingEmailConsumer: empty localPart, secretKey fallback, monitor-<key> ignored when custom set, custom localPart match
        let project_id = Uuid::new_v4();
        let ms_id = Uuid::new_v4();
        let mon_id = Uuid::new_v4();
        let probe_id = Uuid::new_v4();
        let test_id = Uuid::new_v4();
        sqlx::query(r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Mon Cons', 'mon-cons')"#)
            .bind(project_id).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState") VALUES ($1, 1, $2, 'Up', 'mc-up', '#22c55e', 1, true)"#)
            .bind(ms_id).bind(project_id).execute(&pool).await?;
        sqlx::query(
            r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "incomingEmailSecretKey", "incomingEmailCustomLocalPart")
               VALUES ($1, 1, $2, 'Email Mon', 'email-mon', 'Incoming Email', $3, 'sec-email-1', 'alerts-inbox')"#,
        )
        .bind(mon_id).bind(project_id).bind(ms_id).execute(&pool).await?;

        let email_consumer = RawIncomingEmailConsumer {
            pool: pool.clone(),
            evaluator: evaluator.clone(),
            monitor_keys: monitor_keys.clone(),
            key_secrets,
            fallback_job: Arc::new(IncomingEmailIngestJob::new(evaluator.clone(), monitor_keys)),
        };
        assert!(format!("{email_consumer:?}").contains("RawIncomingEmailConsumer"));
        // Empty localPart -> Ok
        email_consumer.run(live_ctx.clone()).await?;
        // secretKey fallback (unknown key -> Dropped -> Ok)
        email_consumer
            .run(WorkerJobContext::new(
                "incoming-email",
                QueueName::MonitorIngest,
                json!({ "secretKey": "unknown-key" }),
                JobDeadline::with_timeout(Duration::from_secs(10)),
            ))
            .await?;
        // Unknown non-monitor localPart -> Ok
        email_consumer
            .run(WorkerJobContext::new(
                "incoming-email",
                QueueName::MonitorIngest,
                json!({ "localPart": "unknown-box" }),
                JobDeadline::with_timeout(Duration::from_secs(10)),
            ))
            .await?;
        // monitor-<key> ignored when custom localPart is configured!
        email_consumer
            .run(WorkerJobContext::new(
                "incoming-email",
                QueueName::MonitorIngest,
                json!({ "localPart": "monitor-sec-email-1" }),
                JobDeadline::with_timeout(Duration::from_secs(10)),
            ))
            .await?;
        // Custom localPart matches monitor and evaluates!
        email_consumer
            .run(WorkerJobContext::new(
                "incoming-email",
                QueueName::MonitorIngest,
                json!({
                    "localPart": "ALERTS-INBOX",
                    "emailFrom": "bot@example.com",
                    "emailTo": "alerts-inbox@in.example.com",
                    "emailSubject": "Ping",
                    "emailBody": "ok",
                    "emailHeaders": { "x-test": "1" },
                    "receivedAt": Utc::now().to_rfc3339()
                }),
                JobDeadline::with_timeout(Duration::from_secs(10)),
            ))
            .await?;

        // Second incoming email monitor WITHOUT custom localPart matches `monitor-<secretKey>` via PresentedKey!
        let mon_key_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "incomingEmailSecretKey")
               VALUES ($1, 1, $2, 'Key Email Mon', 'key-email-mon', 'Incoming Email', $3, 'sec-email-2')"#,
        )
        .bind(mon_key_id)
        .bind(project_id)
        .bind(ms_id)
        .execute(&pool)
        .await?;
        email_consumer
            .run(WorkerJobContext::new(
                "incoming-email",
                QueueName::MonitorIngest,
                json!({
                    "localPart": "monitor-sec-email-2",
                    "emailFrom": "bot@example.com",
                    "emailTo": "monitor-sec-email-2@in.example.com",
                    "emailSubject": "Key Ping",
                    "emailBody": "ok",
                    "receivedAt": Utc::now().to_rfc3339()
                }),
                JobDeadline::with_timeout(Duration::from_secs(10)),
            ))
            .await?;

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

        // 5. ProbeSnmpTrapConsumer & ProbeNetworkDevicePollConsumer (single & batch)
        let snmp_consumer = ProbeSnmpTrapConsumer {
            pool: pool.clone(),
            clickhouse: ds.clickhouse.clone(),
            evaluator: evaluator.clone(),
        };
        assert!(format!("{snmp_consumer:?}").contains("ProbeSnmpTrapConsumer"));
        snmp_consumer.run(live_ctx.clone()).await?;
        snmp_consumer
            .run(WorkerJobContext::new(
                "probe-snmp-trap",
                QueueName::MonitorIngest,
                json!({ "probeId": probe_id.to_string(), "snmpTrap": { "sourceIp": "10.0.0.1", "oid": "1.3.6.1.6.3.1.1.5.3" } }),
                JobDeadline::with_timeout(Duration::from_secs(10)),
            ))
            .await?;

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
