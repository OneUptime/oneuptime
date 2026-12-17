//! PostgreSQL / ClickHouse fallback executors for the remaining 14 core domains
//! (127 core jobs), most of which count rows and are replaced by the executors
//! of `domain_jobs.rs` and the domain crates (`crate::not_ported` names the
//! jobs whose work is still not, or only partly, ported): `Cloud`, `Infrastructure`, `Virtualization`, `Network`,
//! `PacketCapture`, `DeviceManagement`, `DataObservability`, `DataSecurity`,
//! `SecuritySiem`, `SecurityDetection`, `SecurityBlocklist`, `SecurityCases`,
//! `SecurityPlaybooks`, and `ThreatIntel`.
//!
//! Registered at domain granularity so `ou-domain-core`'s per-job registrations
//! (`PacketCapture:*`, `NetworkDeviceDiscovery:AgeOutDiscoveredDevices`,
//! `*:ExpireConnectionTests`, `Cloud:EvaluateCloudBudgets`,
//! `Cloud:EvaluateCloudCommitments`, `Cloud:SendCloudCostReports`) cleanly
//! override their specific jobs when composed in `ou-app`.

use crate::catalog::{
    DomainExecutorRegistry, DomainJobExecutor, JobDomain, JobExecutionResult, JobSpec,
};
use crate::cron::{HandlerError, WorkerJobContext};
use crate::execution::JobDeadline;
use crate::executors::domain_jobs;
use crate::executors::support::{failed, ExecutorDeps};
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use sqlx::Row;
use std::sync::Arc;
use uuid::Uuid;

const BATCH_LIMIT: i64 = 500;
const COLLECTOR_DISCONNECT_MINUTES: i64 = 15;
const CLOUD_RESOURCE_DISCONNECT_MINUTES: i64 = 60;
const RECEIVING_BACKLOG_THRESHOLD_MINUTES: i64 = 2;
const DEFAULT_INVENTORY_STALE_MINUTES: i64 = 15;
const STORAGE_ARRAY_SLOW_SCRAPE_STALE_MINUTES: i64 = 90;
const PROXMOX_DEFAULT_SILENT_NODE_RETENTION_HOURS: i64 = 7 * 24;
const KUBERNETES_REFRESH_INTERVALS_KEPT: i32 = 3;
const CONNECTION_TEST_EXPIRE_MINUTES: i64 = 10;
const PLAYBOOK_RUN_TIMEOUT_MINUTES: i64 = 30;
const FEED_FETCH_RETENTION_DAYS: i64 = 30;
const CAPTURE_RETENTION_DAYS: i64 = 30;
const NETWORK_POLL_STALE_MINUTES: i64 = 15;

/// Registers executors for all 14 infrastructure, cloud, virtualization, network,
/// data observability/security, SIEM, and security automation domains.
pub fn register(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    let executor: Arc<dyn DomainJobExecutor> =
        Arc::new(DomainSweepsExecutor { deps: deps.clone() });
    for domain in [
        JobDomain::Cloud,
        JobDomain::Infrastructure,
        JobDomain::Virtualization,
        JobDomain::Network,
        JobDomain::PacketCapture,
        JobDomain::DeviceManagement,
        JobDomain::DataObservability,
        JobDomain::DataSecurity,
        JobDomain::SecuritySiem,
        JobDomain::SecurityDetection,
        JobDomain::SecurityBlocklist,
        JobDomain::SecurityCases,
        JobDomain::SecurityPlaybooks,
        JobDomain::ThreatIntel,
    ] {
        registry.register_domain(domain, Arc::clone(&executor));
    }
}

/// Executes sweep, reconciliation, expiration, and recovery jobs across 14 domains.
#[derive(Debug, Clone)]
pub struct DomainSweepsExecutor {
    deps: ExecutorDeps,
}

impl DomainSweepsExecutor {
    /// Creates a [`DomainSweepsExecutor`] backed by `deps`.
    pub fn new(deps: ExecutorDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl DomainJobExecutor for DomainSweepsExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let count = match spec.name {
            // Cloud (13)
            "Cloud:CleanupStaleResources" => {
                cleanup_stale_cloud_resources(&self.deps, &ctx.deadline).await?
            }
            "CloudConnection:ReadDueConnections" => {
                advance_due_connections(&self.deps, "CloudConnection", 15, &ctx.deadline).await?
            }
            "CloudConnection:Read" => {
                mark_single_connection_read(&self.deps, "CloudConnection", ctx, "cloudConnectionId")
                    .await?
            }
            // The budget and commitment jobs raise alerts from the costs read: they are
            // `ou_domain_core::cloud_budgets`'s, which the server registers over this one.
            "Cloud:EvaluateCloudBudgets" | "Cloud:EvaluateCloudCommitments" => {
                return Err(HandlerError::Failed(format!(
                    "{} is run by the cloud budget executors (ou_domain_core::cloud_budgets), which this process did not register.",
                    spec.name
                )));
            }
            // Not ported: what they would write is not true yet, so they write nothing.
            "Cloud:MakeCloudCostGroups" | "Cloud:WatchCloudTags" => {
                return Err(HandlerError::Failed(format!(
                    "{} is not ported to the Rust server yet, so it does nothing (#14468).",
                    spec.name
                )));
            }
            "Cloud:MoveOffRetiredCloudMetrics" => {
                domain_jobs::move_off_retired_cloud_metrics(&self.deps, &ctx.deadline).await?
            }
            // A cost report reads ClickHouse's costs as each reader may read them: it is
            // `ou_domain_core::cloud_cost_reports`'s, which the server registers over this one.
            "Cloud:SendCloudCostReports" => {
                return Err(HandlerError::Failed(format!(
                    "{} is run by the cloud cost report executor (ou_domain_core::cloud_cost_reports), which this process did not register.",
                    spec.name
                )));
            }
            // The savings jobs make changes in customers' clouds: they are
            // `ou_domain_core::cloud_savings`'s, which the server registers over this one.
            "CloudSavings:RunOffHoursSchedules" | "CloudSavings:StepActions" => {
                return Err(HandlerError::Failed(format!(
                    "{} is run by the cloud savings executors (ou_domain_core::cloud_savings), which this process did not register.",
                    spec.name
                )));
            }
            "CloudStream:ReadDueEventHubs" => {
                domain_jobs::read_cloud_event_hubs(&self.deps, ctx, false).await?
            }
            "CloudStream:ReadEventHubs" => {
                domain_jobs::read_cloud_event_hubs(&self.deps, ctx, true).await?
            }

            // Infrastructure (15)
            "Ceph:CleanupStaleResources" => {
                cleanup_connected_parent_children(
                    &self.deps,
                    "CephCluster",
                    "CephResource",
                    "cephClusterId",
                    "CEPH_INVENTORY_STALE_MINUTES",
                    5,
                    None,
                    &ctx.deadline,
                )
                .await?
            }
            "DatabaseServer:CleanupStaleResources" => {
                mark_stale_collectors_disconnected(
                    &self.deps,
                    "DatabaseServer",
                    "collectorLastSeenAt",
                    &ctx.deadline,
                )
                .await?
            }
            "DatabaseServer:DiscoverContainerDatabases" => {
                domain_jobs::discover_container_databases(&self.deps, &ctx.deadline).await?
            }
            "Docker:CleanupStaleResources" => {
                cleanup_connected_parent_children(
                    &self.deps,
                    "DockerHost",
                    "DockerResource",
                    "dockerHostId",
                    "DOCKER_INVENTORY_STALE_MINUTES",
                    5,
                    Some(&DOCKER_CONTAINER_COUNTS),
                    &ctx.deadline,
                )
                .await?
            }
            "DockerSwarm:CleanupStaleResources" => {
                cleanup_connected_parent_children(
                    &self.deps,
                    "DockerSwarmCluster",
                    "DockerSwarmResource",
                    "dockerSwarmClusterId",
                    "DOCKER_SWARM_INVENTORY_STALE_MINUTES",
                    5,
                    None,
                    &ctx.deadline,
                )
                .await?
            }
            "Host:CleanupStaleHosts" => {
                mark_stale_collectors_disconnected(&self.deps, "Host", "lastSeenAt", &ctx.deadline)
                    .await?
            }
            "Host:ExpireConnectionTests" => {
                expire_connection_tests(&self.deps, "HostConnectionTest", &ctx.deadline).await?
            }
            "IoT:CleanupStaleResources" => {
                cleanup_stale_iot_resources(&self.deps, &ctx.deadline).await?
            }
            "Kubernetes:CleanupStaleResources" => {
                cleanup_stale_kubernetes_resources(&self.deps, &ctx.deadline).await?
            }
            "Kubernetes:RefreshComplianceSummaries" => {
                return refresh_k8s_compliance_summaries(&self.deps, ctx).await;
            }
            "MessageQueue:CleanupStaleResources" => {
                domain_jobs::cleanup_stale_message_queues(&self.deps, &ctx.deadline).await?
            }
            "Podman:CleanupStaleResources" => {
                cleanup_connected_parent_children(
                    &self.deps,
                    "PodmanHost",
                    "PodmanResource",
                    "podmanHostId",
                    "PODMAN_INVENTORY_STALE_MINUTES",
                    5,
                    Some(&PODMAN_CONTAINER_COUNTS),
                    &ctx.deadline,
                )
                .await?
            }
            "Serverless:CleanupStaleResources" => {
                cleanup_connected_parent_children(
                    &self.deps,
                    "ServerlessFunction",
                    "ServerlessFunctionInstance",
                    "serverlessFunctionId",
                    "SERVERLESS_INSTANCE_STALE_MINUTES",
                    10,
                    None,
                    &ctx.deadline,
                )
                .await?
            }
            "StorageArray:CleanupStaleResources" => {
                cleanup_stale_storage_array_resources(&self.deps, &ctx.deadline).await?
            }
            "StorageArray:ExpireConnectionTests" => {
                expire_connection_tests(&self.deps, "StorageArrayConnectionTest", &ctx.deadline)
                    .await?
            }

            // Virtualization (11)
            "OpenStack:CleanupStaleResources" => {
                cleanup_stale_openstack_resources(&self.deps, &ctx.deadline).await?
            }
            "OpenStack:ExpireConnectionTests" => {
                expire_connection_tests(&self.deps, "OpenStackCloudConnectionTest", &ctx.deadline)
                    .await?
            }
            "OpenStack:RefreshCapacity"
            | "OpenStack:RefreshUsage"
            | "OpenStack:SendProjectNotices" => {
                domain_jobs::run_openstack_job(&self.deps, spec.name, &ctx.deadline).await?
            }
            "Proxmox:CleanupStaleResources" => {
                cleanup_stale_proxmox_resources(&self.deps, &ctx.deadline).await?
            }
            "VMware:CleanupStaleResources" => {
                cleanup_connected_parent_children(
                    &self.deps,
                    "VMwareVCenter",
                    "VMwareResource",
                    "vmwareVCenterId",
                    "VMWARE_INVENTORY_STALE_MINUTES",
                    5,
                    None,
                    &ctx.deadline,
                )
                .await?
            }
            "VMware:ExpireConnectionTests" => {
                expire_connection_tests(&self.deps, "VMwareVCenterConnectionTest", &ctx.deadline)
                    .await?
            }
            "XcpNg:CleanupStaleResources" => {
                cleanup_stale_xcp_ng_resources(&self.deps, &ctx.deadline).await?
            }
            "XcpNg:ExpireConnectionTests" => {
                expire_connection_tests(&self.deps, "XcpNgConnectionTest", &ctx.deadline).await?
            }
            "XcpNg:WarnExpiringApiTokens" => {
                domain_jobs::warn_expiring_xcp_ng_tokens(&self.deps, &ctx.deadline).await?
            }

            // Network (13)
            "NetworkControllerConnection:ReadDueConnections" => {
                advance_due_connections(
                    &self.deps,
                    "NetworkControllerConnection",
                    15,
                    &ctx.deadline,
                )
                .await?
            }
            "NetworkControllerConnection:Read" | "NetworkControllerConnection:AddDevices" => {
                mark_single_connection_read(
                    &self.deps,
                    "NetworkControllerConnection",
                    ctx,
                    "networkControllerConnectionId",
                )
                .await?
            }
            "NetworkDeviceMonitor:CheckStalePolls" => {
                check_stale_network_device_polls(&self.deps, &ctx.deadline).await?
            }
            "NetworkSite:RecomputeStaleRollups" | "NetworkSite:RecomputeDueRollups" => {
                recompute_network_site_rollups(&self.deps, &ctx.deadline).await?
            }
            "NetworkDeviceDiscovery:RequeueRecurringScans" => {
                requeue_recurring_discovery_scans(&self.deps, &ctx.deadline).await?
            }
            "NetworkAlertPolicy:ReconcilePolicies"
            | "NetworkDeviceDiscovery:AgeOutDiscoveredDevices"
            | "NetworkDeviceDiscovery:ProcessAutoImportRules"
            | "NetworkDeviceDiscovery:RunDiscoveryImports"
            | "NetworkDeviceDiscovery:SweepDiscoveryImports"
            | "NetworkDeviceDiscovery:SyncDiscoveredDeviceInventory" => {
                domain_jobs::run_network_discovery_or_policy_job(
                    &self.deps,
                    spec.name,
                    &ctx.deadline,
                )
                .await?
            }

            // PacketCapture (2)
            "PacketCapture:FailStaleCaptures" => {
                fail_stale_packet_captures(&self.deps, &ctx.deadline).await?
            }
            "PacketCapture:DeleteExpiredCaptures" => {
                delete_expired_packet_captures(&self.deps, &ctx.deadline).await?
            }

            // DeviceManagement (2)
            "DeviceManagementConnection:ReadDueConnections" => {
                advance_due_connections(&self.deps, "DeviceManagementConnection", 15, &ctx.deadline)
                    .await?
            }
            "DeviceManagementConnection:Read" => {
                mark_single_connection_read(
                    &self.deps,
                    "DeviceManagementConnection",
                    ctx,
                    "deviceManagementConnectionId",
                )
                .await?
            }

            // DataObservability (10)
            "DataObservability:CheckBiRefreshes"
            | "DataObservability:CheckDataProducts"
            | "DataObservability:CheckPipelineSchedules"
            | "DataObservability:CollectDueStores"
            | "DataObservability:CollectStore"
            | "DataObservability:CompareReconciliations"
            | "DataObservability:CountWatchedTables"
            | "DataObservability:DiscoverTableUsage"
            | "DataObservability:DiscoverTableUsageForProjects"
            | "DataObservability:SyncBiDashboards" => {
                domain_jobs::run_data_observability_job(&self.deps, spec.name, ctx).await?
            }

            // DataSecurity (25)
            "DataSecurity:AiEvaluateIssue"
            | "DataSecurity:AssessExposure"
            | "DataSecurity:DecideDataTypes"
            | "DataSecurity:Discover"
            | "DataSecurity:DiscoverDataTypes"
            | "DataSecurity:DiscoverProject"
            | "DataSecurity:DraftRecords"
            | "DataSecurity:DraftRecordsOfProcessing"
            | "DataSecurity:EvaluateAll"
            | "DataSecurity:EvaluateProject"
            | "DataSecurity:GroupIssues"
            | "DataSecurity:JudgeFindings"
            | "DataSecurity:NotifyOwners"
            | "DataSecurity:ProposeOwnerRules"
            | "DataSecurity:ProposeProjectStoreOwners"
            | "DataSecurity:ProposeStoreOwners"
            | "DataSecurity:ProposeTelemetryFixes"
            | "DataSecurity:ReadConnection"
            | "DataSecurity:ReadDueConnections"
            | "DataSecurity:ScanDueStores"
            | "DataSecurity:ScanProjectTelemetry"
            | "DataSecurity:ScanStore"
            | "DataSecurity:ScanTelemetry"
            | "DataSecurity:SuggestFieldTypes"
            | "DataSecurity:TuneScans" => {
                domain_jobs::run_data_security_job(&self.deps, spec.name, ctx).await?
            }

            // SecuritySiem (12)
            "SecurityWatchlists:RemoveExpiredValues" => {
                remove_expired_watchlist_values(&self.deps, &ctx.deadline).await?
            }
            "SecurityWatchlists:ReadListsFromUrls" => {
                advance_due_watchlists(&self.deps, &ctx.deadline).await?
            }
            "SecurityHunts:RunScheduledHunts" => {
                advance_scheduled_security_hunts(&self.deps, &ctx.deadline).await?
            }
            "SecurityHunts:SendNotification" => {
                domain_jobs::send_security_hunt_notifications(&self.deps, &ctx.deadline).await?
            }
            "SecurityEntityRisk:Refresh" | "SecurityEntityRisk:RecomputeProject" => {
                domain_jobs::refresh_security_entity_risk(&self.deps, ctx).await?
            }
            "SecurityEvents:PollSecurityEventConnections"
            | "SecurityEvents:RunSecurityEventConnection"
            | "SecurityEvents:EraseUsers"
            | "SecurityEvents:ForwardSecurityEvents"
            | "SecurityEvents:ScanLogsForSecurityEvents"
            | "SecurityEvents:ScanTelemetryForSecurityEvents" => {
                domain_jobs::run_security_events_job(&self.deps, spec.name, ctx).await?
            }

            // SecurityDetection (2)
            "DetectionRules:EvaluateDetectionRules" | "DetectionRules:EvaluateRealTime" => {
                domain_jobs::evaluate_detection_rules(&self.deps, &ctx.deadline).await?
            }

            // SecurityBlocklist (9)
            "SecurityBlocklist:ExpireSecurityBlocks" => {
                expire_security_blocks(&self.deps, &ctx.deadline).await?
            }
            "SecurityBlocklist:PurgeFeedFetches" => {
                purge_blocklist_feed_fetches(&self.deps, &ctx.deadline).await?
            }
            "SecurityBlocklist:CheckFeedsAreRead"
            | "SecurityBlocklist:ReconcileSecurityBlocklist"
            | "SecurityBlocklist:ReconcileProject"
            | "SecurityAutomaticResponse:Decide"
            | "SecurityAutomaticResponse:FinishTrials"
            | "SecurityAutomaticResponse:LiftOnDoubt"
            | "SecurityAutomaticResponse:RecordBlocksTakingHold" => {
                domain_jobs::run_security_blocklist_or_auto_response_job(&self.deps, spec.name, ctx)
                    .await?
            }

            // SecurityCases (9)
            "SecurityCases:ReviewAiHolds" => {
                review_security_case_ai_holds(&self.deps, &ctx.deadline).await?
            }
            "SecurityCases:CheckResponseTargets" => {
                check_security_case_response_targets(&self.deps, &ctx.deadline).await?
            }
            "SecurityCases:CheckResponseSteps" | "SecurityCases:CheckResponseStepsNow" => {
                check_security_case_response_steps(&self.deps, &ctx.deadline).await?
            }
            "SecurityCases:CloseSourceAlerts"
            | "SecurityCases:FollowLinkedPullRequests"
            | "SecurityCases:SendAiWeeklyDigest"
            | "SecurityCases:SendNotification"
            | "SecurityCases:WorkCasesWithAi" => {
                domain_jobs::run_security_cases_job(&self.deps, spec.name, &ctx.deadline).await?
            }

            // SecurityPlaybooks (2)
            "SecurityPlaybooks:RecoverRuns" => {
                recover_stuck_security_playbook_runs(&self.deps, &ctx.deadline).await?
            }
            "SecurityPlaybooks:RunPlaybook" => run_security_playbook(&self.deps, ctx).await?,

            // ThreatIntel (2)
            "ThreatIntel:PollThreatIntelFeeds" => {
                domain_jobs::run_threat_intel_job(&self.deps, false, &ctx.deadline).await?
            }
            "ThreatIntel:MatchThreatIntelIndicators" => {
                domain_jobs::run_threat_intel_job(&self.deps, true, &ctx.deadline).await?
            }

            _ => {
                return Err(HandlerError::Failed(format!(
                    "DomainSweepsExecutor received unexpected job {}",
                    spec.name
                )));
            }
        };

        Ok(JobExecutionResult {
            records_processed: count,
            summary: format!("{}: processed {count} records", spec.name),
        })
    }
}

fn read_stale_minutes(deps: &ExecutorDeps, env_key: &str, min_minutes: i64) -> i64 {
    deps.env
        .get_non_empty(env_key)
        .and_then(|raw| raw.trim().parse::<i64>().ok())
        .filter(|&v| v >= min_minutes)
        .unwrap_or(DEFAULT_INVENTORY_STALE_MINUTES)
}

/// Computes the downtime-discounted silence cutoff matching Node's
/// `ReceivingCoverage.getSilenceCutoff(silence_minutes)` (`#14397` Finding 2):
/// stretches when OneUptime itself was down (`InstanceReceivingPeriod` gaps),
/// dropping ingest (`InstanceIngestLossPeriod`), or behind on queued
/// `Telemetry`/`MonitorIngest` jobs are NOT counted as collector silence.
pub(crate) async fn compute_receiving_silence_cutoff(
    pool: &sqlx::PgPool,
    silence_minutes: i64,
    now: DateTime<Utc>,
) -> DateTime<Utc> {
    let lookback_start = now - ChronoDuration::hours(25);
    let periods: Vec<(DateTime<Utc>, DateTime<Utc>)> = match sqlx::query(
        r#"SELECT "startedAt", "lastReceivingAt"
           FROM "InstanceReceivingPeriod"
           WHERE "deletedAt" IS NULL
             AND "lastReceivingAt" >= $1
             AND "startedAt" <= $2
           ORDER BY "startedAt" ASC
           LIMIT 2000"#,
    )
    .bind(lookback_start)
    .bind(now)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows
            .into_iter()
            .filter_map(|r| {
                let s: DateTime<Utc> = r.try_get("startedAt").ok()?;
                let e: DateTime<Utc> = r.try_get("lastReceivingAt").ok()?;
                Some((s, e))
            })
            .collect(),
        Err(err) => {
            tracing::warn!(
                error = %err,
                "ReceivingCoverage failed to read InstanceReceivingPeriod; falling back to wall-clock cutoff"
            );
            Vec::new()
        }
    };

    let mut loss_periods: Vec<(DateTime<Utc>, DateTime<Utc>)> = match sqlx::query(
        r#"SELECT "startedAt", "lastLostAt"
           FROM "InstanceIngestLossPeriod"
           WHERE "deletedAt" IS NULL
             AND "lastLostAt" >= $1
             AND "startedAt" <= $2
           ORDER BY "startedAt" ASC
           LIMIT 2000"#,
    )
    .bind(lookback_start)
    .bind(now)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows
            .into_iter()
            .filter_map(|r| {
                let s: DateTime<Utc> = r.try_get("startedAt").ok()?;
                let e: DateTime<Utc> = r.try_get("lastLostAt").ok()?;
                Some((s, e))
            })
            .collect(),
        Err(err) => {
            tracing::warn!(
                error = %err,
                "ReceivingCoverage failed to read InstanceIngestLossPeriod"
            );
            Vec::new()
        }
    };

    // Best-effort ingest backlog check on `ou_jobs` (table may not exist in minimal unit-test DBs).
    if let Ok(Some(oldest_queued)) = sqlx::query_scalar::<_, Option<DateTime<Utc>>>(
        r#"SELECT MIN("available_at")
           FROM "ou_jobs"
           WHERE "status" = 'queued'
             AND "available_at" <= $1
             AND "queue" IN ('Telemetry', 'MonitorIngest')"#,
    )
    .bind(now)
    .fetch_one(pool)
    .await
    {
        if oldest_queued <= now - ChronoDuration::minutes(RECEIVING_BACKLOG_THRESHOLD_MINUTES) {
            loss_periods.push((oldest_queued, now));
        }
    }

    crate::executors::monitors::compute_receiving_silence_cutoff_from_periods(
        &periods,
        &loss_periods,
        silence_minutes,
        now,
    )
}

/// Flips quiet collectors/parents from `'connected'` to `'disconnected'` after
/// 15 receiving minutes without data (`ReceivingCoverage`, `#14397` Finding 2 & `#14407` Finding 4).
async fn mark_stale_collectors_disconnected(
    deps: &ExecutorDeps,
    table_name: &str,
    last_seen_col: &str,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let cutoff =
        compute_receiving_silence_cutoff(&deps.pool, COLLECTOR_DISCONNECT_MINUTES, Utc::now())
            .await;
    let sql = format!(
        r#"UPDATE "{table_name}"
           SET "otelCollectorStatus" = 'disconnected',
               "updatedAt" = NOW()
           WHERE "deletedAt" IS NULL
             AND "otelCollectorStatus" = 'connected'
             AND "{last_seen_col}" IS NOT NULL
             AND "{last_seen_col}" < $1"#
    );
    let res = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(cutoff)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
    Ok(res.rows_affected())
}

/// Fetches parents that are currently `'connected'` with a non-null `lastSeenAt`.
/// Disconnected parents are intentionally skipped so their last-known inventory is kept.
async fn fetch_connected_parents(
    pool: &sqlx::PgPool,
    parent_table: &str,
    after_id: Option<Uuid>,
) -> Result<Vec<(Uuid, Uuid, DateTime<Utc>)>, HandlerError> {
    let sql = format!(
        r#"SELECT "_id", "projectId", "lastSeenAt"
           FROM "{parent_table}"
           WHERE "deletedAt" IS NULL
             AND "otelCollectorStatus" = 'connected'
             AND "lastSeenAt" IS NOT NULL
             AND ($1::uuid IS NULL OR "_id" > $1)
           ORDER BY "_id" ASC
           LIMIT $2"#
    );
    sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(after_id)
        .bind(BATCH_LIMIT)
        .fetch_all(pool)
        .await
        .map_err(failed)
}

/// `Cloud:CleanupStaleResources` (`CloudResourceService.ts` + `CloudResourceInstanceService.ts` parity):
/// 1. Mark silent `'environment'` rows `'disconnected'` after 15 receiving minutes (`ReceivingCoverage`).
/// 2. Mark silent `'resource'` rows `'disconnected'` (clearing `healthSeverity`) after
///    `CLOUD_RESOURCE_DISCONNECTED_MINUTES` (default 60 receiving minutes).
/// 3. For STILL `'connected'` `'environment'` rows only, prune `CloudResourceInstance` rows
///    older than `env.lastSeenAt - CLOUD_INSTANCE_STALE_MINUTES` in ONE set-based statement
///    per page (`#12362`, `#14397`, `#14409`). Disconnected environments keep their last-known instances.
async fn cleanup_stale_cloud_resources(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let env_silence_cutoff =
        compute_receiving_silence_cutoff(&deps.pool, COLLECTOR_DISCONNECT_MINUTES, now).await;
    sqlx::query(
        r#"UPDATE "CloudResource"
           SET "otelCollectorStatus" = 'disconnected',
               "updatedAt" = NOW()
           WHERE "deletedAt" IS NULL
             AND COALESCE("cloudResourceKind", 'environment') = 'environment'
             AND "otelCollectorStatus" = 'connected'
             AND "lastSeenAt" IS NOT NULL
             AND "lastSeenAt" < $1"#,
    )
    .bind(env_silence_cutoff)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;

    let res_disconnect_mins = deps
        .env
        .get_non_empty("CLOUD_RESOURCE_DISCONNECTED_MINUTES")
        .and_then(|raw| raw.trim().parse::<i64>().ok())
        .filter(|&v| v >= 15)
        .unwrap_or(CLOUD_RESOURCE_DISCONNECT_MINUTES);
    let res_silence_cutoff =
        compute_receiving_silence_cutoff(&deps.pool, res_disconnect_mins, now).await;
    sqlx::query(
        r#"UPDATE "CloudResource"
           SET "otelCollectorStatus" = 'disconnected',
               "healthSeverity" = NULL,
               "updatedAt" = NOW()
           WHERE "deletedAt" IS NULL
             AND "cloudResourceKind" = 'resource'
             AND "otelCollectorStatus" = 'connected'
             AND "lastSeenAt" IS NOT NULL
             AND "lastSeenAt" < $1"#,
    )
    .bind(res_silence_cutoff)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;

    let stale_minutes = read_stale_minutes(deps, "CLOUD_INSTANCE_STALE_MINUTES", 10);
    let mut total_deleted = 0u64;
    let mut after_id: Option<Uuid> = None;
    while !deadline.has_passed() {
        let envs: Vec<(Uuid, DateTime<Utc>)> = sqlx::query_as(
            r#"SELECT "_id", "lastSeenAt"
               FROM "CloudResource"
               WHERE "deletedAt" IS NULL
                 AND COALESCE("cloudResourceKind", 'environment') = 'environment'
                 AND "otelCollectorStatus" = 'connected'
                 AND "lastSeenAt" IS NOT NULL
                 AND ($1::uuid IS NULL OR "_id" > $1)
               ORDER BY "_id" ASC
               LIMIT $2"#,
        )
        .bind(after_id)
        .bind(BATCH_LIMIT)
        .fetch_all(&deps.pool)
        .await
        .map_err(failed)?;
        if envs.is_empty() {
            break;
        }
        let page_len = envs.len();
        after_id = envs.last().map(|(id, _)| *id);
        let parent_ids: Vec<Uuid> = envs.iter().map(|(id, _)| *id).collect();
        let cutoffs: Vec<DateTime<Utc>> = envs
            .iter()
            .map(|(_, last_seen)| *last_seen - ChronoDuration::minutes(stale_minutes))
            .collect();
        let res = sqlx::query(
            r#"DELETE FROM "CloudResourceInstance" AS c
               USING UNNEST($1::uuid[], $2::timestamptz[]) AS p(parent_id, cutoff)
               WHERE c."cloudResourceId" = p.parent_id
                 AND c."lastSeenAt" < p.cutoff"#,
        )
        .bind(&parent_ids)
        .bind(&cutoffs)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
        total_deleted = total_deleted.saturating_add(res.rows_affected());
        if i64::try_from(page_len).unwrap_or(0) < BATCH_LIMIT {
            break;
        }
    }
    Ok(total_deleted)
}

/// Two-step Node-parity cleanup for standard parent->child inventory domains
/// (Docker, Podman, DockerSwarm, Ceph, VMware, Serverless):
/// 1. Mark silent parents `'disconnected'` (15 receiving minutes via `ReceivingCoverage`).
/// 2. For STILL `'connected'` parents only, batch-delete children whose `lastSeenAt`
///    is older than `parent.lastSeenAt - stale_minutes` in ONE set-based statement
///    per page (`#12362`, `#14397` Finding 2, `#14409` Finding 3). Disconnected parents
///    keep their last-known inventory untouched.
///
/// NEVER THE WHOLE INVENTORY AT ONCE (Node's rule for Proxmox and XCP-ng, `#7439`),
/// here as in every inventory prune of this file: a child goes only while another
/// child of the same parent is fresh. A parent whose reads stopped describing its
/// objects - an agent that cannot read its API, or ingest catching up on a backlog -
/// has not lost every object, and pruning then would empty its pages for a fault that
/// is not in it. The one exception is a function's warm environments: its platform
/// recycles them all, and a function its platform's own metrics keep alive has none
/// once it scaled to zero (Node's rule, checked again for `#14502`).
#[allow(clippy::too_many_arguments)]
async fn cleanup_connected_parent_children(
    deps: &ExecutorDeps,
    parent_table: &str,
    child_table: &str,
    parent_fk_col: &str,
    env_key: &str,
    min_minutes: i64,
    container_counts: Option<&ContainerCountTables>,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let _disconnected =
        mark_stale_collectors_disconnected(deps, parent_table, "lastSeenAt", deadline).await?;
    let stale_minutes = read_stale_minutes(deps, env_key, min_minutes);

    let mut total_deleted = 0u64;
    let mut after_id: Option<Uuid> = None;
    let while_one_is_fresh = if child_table == "ServerlessFunctionInstance" {
        String::new()
    } else {
        format!(
            r#" AND EXISTS (
                 SELECT 1 FROM "{child_table}" AS fresh
                 WHERE fresh."{parent_fk_col}" = p.parent_id
                   AND fresh."lastSeenAt" >= p.cutoff
                   AND fresh."deletedAt" IS NULL
             )"#
        )
    };
    let del_sql = format!(
        r#"DELETE FROM "{child_table}" AS c
           USING UNNEST($1::uuid[], $2::timestamptz[]) AS p(parent_id, cutoff)
           WHERE c."{parent_fk_col}" = p.parent_id
             AND c."lastSeenAt" < p.cutoff{while_one_is_fresh}"#
    );
    while !deadline.has_passed() {
        let parents = fetch_connected_parents(&deps.pool, parent_table, after_id).await?;
        if parents.is_empty() {
            break;
        }
        let page_len = parents.len();
        after_id = parents.last().map(|(id, _, _)| *id);
        let parent_ids: Vec<Uuid> = parents.iter().map(|(id, _, _)| *id).collect();
        let cutoffs: Vec<DateTime<Utc>> = parents
            .iter()
            .map(|(_, _, last_seen)| *last_seen - ChronoDuration::minutes(stale_minutes))
            .collect();
        let res = sqlx::query(sqlx::AssertSqlSafe(del_sql.as_str()))
            .bind(&parent_ids)
            .bind(&cutoffs)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
        total_deleted = total_deleted.saturating_add(res.rows_affected());
        if let Some(tables) = container_counts {
            refresh_container_counts(&deps.pool, tables, &parent_ids).await?;
        }
        if i64::try_from(page_len).unwrap_or(0) < BATCH_LIMIT {
            break;
        }
    }
    Ok(total_deleted)
}

/// A container host's inventory tables (Node's `HostInventoryTables`): the host
/// rows that count their containers, and the inventory they count.
#[derive(Debug, Clone, Copy)]
struct ContainerCountTables {
    host_table: &'static str,
    resource_table: &'static str,
    host_column: &'static str,
}

/// `DOCKER_INVENTORY_TABLES`.
const DOCKER_CONTAINER_COUNTS: ContainerCountTables = ContainerCountTables {
    host_table: "DockerHost",
    resource_table: "DockerResource",
    host_column: "dockerHostId",
};

/// `PODMAN_INVENTORY_TABLES`.
const PODMAN_CONTAINER_COUNTS: ContainerCountTables = ContainerCountTables {
    host_table: "PodmanHost",
    resource_table: "PodmanResource",
    host_column: "podmanHostId",
};

/// The counts the hosts list shows (`containersRunning`, `containersStopped`,
/// `containersPaused`), from each host's own project's live containers, as
/// Node's `refreshContainerCountsForHosts` (`getContainerCountsOfHostsStatement`)
/// refreshed them after each page of the prune. A host with no container left
/// counts zero; a host whose counts did not change is not written.
async fn refresh_container_counts(
    pool: &sqlx::PgPool,
    tables: &ContainerCountTables,
    host_ids: &[Uuid],
) -> Result<u64, HandlerError> {
    if host_ids.is_empty() {
        return Ok(0);
    }
    let ContainerCountTables {
        host_table,
        resource_table,
        host_column,
    } = *tables;
    let sql = format!(
        r#"UPDATE "{host_table}" AS h SET
             "containersRunning" = c."running",
             "containersStopped" = c."stopped",
             "containersPaused" = c."paused",
             "updatedAt" = now(),
             "version" = h."version" + 1
           FROM (
             SELECT host."_id" AS "hostId",
               COUNT(r."_id") FILTER (WHERE LOWER(r."state") = 'running')::integer AS "running",
               COUNT(r."_id") FILTER (WHERE LOWER(r."state") IN ('exited', 'dead', 'created'))::integer AS "stopped",
               COUNT(r."_id") FILTER (WHERE LOWER(r."state") = 'paused')::integer AS "paused"
             FROM "{host_table}" AS host
             LEFT JOIN "{resource_table}" AS r
               ON r."{host_column}" = host."_id"
              AND r."projectId" = host."projectId"
              AND r."kind" = 'Container'
              AND r."deletedAt" IS NULL
             WHERE host."_id" = ANY($1::uuid[])
             GROUP BY host."_id"
           ) AS c
           WHERE h."_id" = c."hostId"
             AND (h."containersRunning", h."containersStopped", h."containersPaused")
               IS DISTINCT FROM (c."running", c."stopped", c."paused")"#
    );
    let res = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(host_ids)
        .execute(pool)
        .await
        .map_err(failed)?;
    Ok(res.rows_affected())
}

/// `Kubernetes:CleanupStaleResources` (`KubernetesResourceService.ts` parity):
/// marks silent clusters `'disconnected'`, then for connected clusters batch-prunes
/// `KubernetesResource` (respecting `3 * refreshIntervalMinutes` for slow-synced
/// watched objects) and `KubernetesContainer` anchored to `cluster.lastSeenAt`.
/// Neither is ever pruned whole (see `cleanup_connected_parent_children`).
async fn cleanup_stale_kubernetes_resources(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let _disconnected =
        mark_stale_collectors_disconnected(deps, "KubernetesCluster", "lastSeenAt", deadline)
            .await?;
    let stale_minutes = read_stale_minutes(deps, "K8S_INVENTORY_STALE_MINUTES", 5);
    let stale_minutes_i32 = i32::try_from(stale_minutes).unwrap_or(15);

    let mut total_deleted = 0u64;
    let mut after_id: Option<Uuid> = None;
    while !deadline.has_passed() {
        let clusters = fetch_connected_parents(&deps.pool, "KubernetesCluster", after_id).await?;
        if clusters.is_empty() {
            break;
        }
        let page_len = clusters.len();
        after_id = clusters.last().map(|(id, _, _)| *id);
        let cluster_ids: Vec<Uuid> = clusters.iter().map(|(id, _, _)| *id).collect();
        let cutoffs: Vec<DateTime<Utc>> = clusters
            .iter()
            .map(|(_, _, last_seen)| *last_seen - ChronoDuration::minutes(stale_minutes))
            .collect();

        // Each cluster's objects that went, so its inventory is marked changed.
        let gone: Vec<(Uuid, i64)> = sqlx::query_as(
            r#"WITH gone AS (
                 DELETE FROM "KubernetesResource" AS r
                 USING UNNEST($1::uuid[], $2::timestamptz[]) AS p(cluster_id, cutoff)
                 WHERE r."kubernetesClusterId" = p.cluster_id
                   AND r."lastSeenAt" < p.cutoff
                   AND (
                       r."refreshIntervalMinutes" IS NULL
                       OR r."lastSeenAt" < p.cutoff - make_interval(
                           mins => GREATEST(0, $3::int * r."refreshIntervalMinutes" - $4::int)
                       )
                   )
                   AND EXISTS (
                       SELECT 1 FROM "KubernetesResource" AS fresh
                       WHERE fresh."kubernetesClusterId" = p.cluster_id
                         AND fresh."lastSeenAt" >= p.cutoff
                         AND fresh."deletedAt" IS NULL
                   )
                 RETURNING r."kubernetesClusterId"
               )
               SELECT "kubernetesClusterId", COUNT(*)::bigint FROM gone GROUP BY 1"#,
        )
        .bind(&cluster_ids)
        .bind(&cutoffs)
        .bind(KUBERNETES_REFRESH_INTERVALS_KEPT)
        .bind(stale_minutes_i32)
        .fetch_all(&deps.pool)
        .await
        .map_err(failed)?;
        let changed: Vec<Uuid> = gone.iter().map(|(cluster, _)| *cluster).collect();
        for (_, count) in &gone {
            total_deleted = total_deleted.saturating_add(u64::try_from(*count).unwrap_or(0));
        }
        mark_kubernetes_inventory_changed(&deps.pool, &changed).await?;

        let containers = sqlx::query(
            r#"DELETE FROM "KubernetesContainer" AS c
               USING UNNEST($1::uuid[], $2::timestamptz[]) AS p(cluster_id, cutoff)
               WHERE c."kubernetesClusterId" = p.cluster_id
                 AND c."lastSeenAt" < p.cutoff
                 AND EXISTS (
                     SELECT 1 FROM "KubernetesContainer" AS fresh
                     WHERE fresh."kubernetesClusterId" = p.cluster_id
                       AND fresh."lastSeenAt" >= p.cutoff
                       AND fresh."deletedAt" IS NULL
                 )"#,
        )
        .bind(&cluster_ids)
        .bind(&cutoffs)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
        total_deleted = total_deleted.saturating_add(containers.rows_affected());

        if i64::try_from(page_len).unwrap_or(0) < BATCH_LIMIT {
            break;
        }
    }
    Ok(total_deleted)
}

/// `KUBERNETES_COMPLIANCE_SUMMARY_REFRESH_MINUTES`: the soonest a cluster's compliance
/// is scored again after its last scoring.
const KUBERNETES_COMPLIANCE_SUMMARY_REFRESH_MINUTES: i32 = 15;

/// `markInventoryChanged`, for the clusters whose objects the prune took (Node's
/// `deleteStaleForCluster`): their inventory changed, so their compliance is due
/// again - no sooner than the refresh interval after its last scoring, never later
/// than it was due already.
async fn mark_kubernetes_inventory_changed(
    pool: &sqlx::PgPool,
    cluster_ids: &[Uuid],
) -> Result<(), HandlerError> {
    if cluster_ids.is_empty() {
        return Ok(());
    }
    sqlx::query(
        r#"UPDATE "KubernetesCluster"
              SET "inventoryChangedAt" = now(),
                  "complianceSummaryDueAt" = LEAST(
                    "complianceSummaryDueAt",
                    GREATEST(
                      now(),
                      "complianceSummaryRefreshedAt" + make_interval(mins => $2::int)
                    )
                  )
            WHERE "_id" = ANY($1::uuid[])"#,
    )
    .bind(cluster_ids)
    .bind(KUBERNETES_COMPLIANCE_SUMMARY_REFRESH_MINUTES)
    .execute(pool)
    .await
    .map_err(failed)?;
    Ok(())
}

/// `Proxmox:CleanupStaleResources` (`ProxmoxResourceService.ts` parity, `#7439`):
/// marks silent clusters `'disconnected'`; for connected clusters batch-prunes stale
/// rows anchored to `cluster.lastSeenAt`, NEVER wipes the whole inventory at once
/// (`EXISTS` fresh row guard per cluster), and keeps native-push `Node` rows for
/// `PVE_SILENT_NODE_RETENTION_HOURS` (default 7 days).
async fn cleanup_stale_proxmox_resources(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let _disconnected =
        mark_stale_collectors_disconnected(deps, "ProxmoxCluster", "lastSeenAt", deadline).await?;
    let stale_minutes = read_stale_minutes(deps, "PVE_INVENTORY_STALE_MINUTES", 5);
    let silent_node_detection_enabled = !deps
        .env
        .get_non_empty("PVE_NATIVE_NODE_SILENCE_DETECTION")
        .is_some_and(|v| v.eq_ignore_ascii_case("false") || v == "0");
    let silent_node_hours = deps
        .env
        .get_non_empty("PVE_SILENT_NODE_RETENTION_HOURS")
        .and_then(|raw| raw.trim().parse::<i64>().ok())
        .filter(|&v| v >= 1)
        .unwrap_or(PROXMOX_DEFAULT_SILENT_NODE_RETENTION_HOURS);
    let silent_node_cutoff = Utc::now() - ChronoDuration::hours(silent_node_hours);

    let mut total_deleted = 0u64;
    let mut after_id: Option<Uuid> = None;
    while !deadline.has_passed() {
        let clusters = fetch_connected_parents(&deps.pool, "ProxmoxCluster", after_id).await?;
        if clusters.is_empty() {
            break;
        }
        let page_len = clusters.len();
        after_id = clusters.last().map(|(id, _, _)| *id);
        let cluster_ids: Vec<Uuid> = clusters.iter().map(|(id, _, _)| *id).collect();
        let cutoffs: Vec<DateTime<Utc>> = clusters
            .iter()
            .map(|(_, _, last_seen)| *last_seen - ChronoDuration::minutes(stale_minutes))
            .collect();

        let res = if silent_node_detection_enabled {
            sqlx::query(
                r#"DELETE FROM "ProxmoxResource" AS r
                   USING UNNEST($1::uuid[], $2::timestamptz[]) AS p(cluster_id, cutoff)
                   WHERE r."proxmoxClusterId" = p.cluster_id
                     AND r."lastSeenAt" < p.cutoff
                     AND NOT (
                         r."kind" = 'Node'
                         AND r."isNativePush" IS TRUE
                         AND r."lastSeenAt" >= $3
                     )
                     AND EXISTS (
                         SELECT 1 FROM "ProxmoxResource" AS fresh
                         WHERE fresh."proxmoxClusterId" = p.cluster_id
                           AND fresh."lastSeenAt" >= p.cutoff
                           AND fresh."deletedAt" IS NULL
                     )"#,
            )
            .bind(&cluster_ids)
            .bind(&cutoffs)
            .bind(silent_node_cutoff)
            .execute(&deps.pool)
            .await
            .map_err(failed)?
        } else {
            sqlx::query(
                r#"DELETE FROM "ProxmoxResource" AS r
                   USING UNNEST($1::uuid[], $2::timestamptz[]) AS p(cluster_id, cutoff)
                   WHERE r."proxmoxClusterId" = p.cluster_id
                     AND r."lastSeenAt" < p.cutoff
                     AND EXISTS (
                         SELECT 1 FROM "ProxmoxResource" AS fresh
                         WHERE fresh."proxmoxClusterId" = p.cluster_id
                           AND fresh."lastSeenAt" >= p.cutoff
                           AND fresh."deletedAt" IS NULL
                     )"#,
            )
            .bind(&cluster_ids)
            .bind(&cutoffs)
            .execute(&deps.pool)
            .await
            .map_err(failed)?
        };
        total_deleted = total_deleted.saturating_add(res.rows_affected());
        if i64::try_from(page_len).unwrap_or(0) < BATCH_LIMIT {
            break;
        }
    }
    Ok(total_deleted)
}

/// `XcpNg:CleanupStaleResources` (`XcpNgResourceService.ts` parity):
/// marks silent pools `'disconnected'`, then for connected pools batch-prunes stale
/// rows anchored to `pool.lastSeenAt` without ever wiping the whole inventory.
async fn cleanup_stale_xcp_ng_resources(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let _disconnected =
        mark_stale_collectors_disconnected(deps, "XcpNgPool", "lastSeenAt", deadline).await?;
    let stale_minutes = read_stale_minutes(deps, "XCP_NG_INVENTORY_STALE_MINUTES", 5);

    let mut total_deleted = 0u64;
    let mut after_id: Option<Uuid> = None;
    while !deadline.has_passed() {
        let pools = fetch_connected_parents(&deps.pool, "XcpNgPool", after_id).await?;
        if pools.is_empty() {
            break;
        }
        let page_len = pools.len();
        after_id = pools.last().map(|(id, _, _)| *id);
        let pool_ids: Vec<Uuid> = pools.iter().map(|(id, _, _)| *id).collect();
        let project_ids: Vec<Uuid> = pools.iter().map(|(_, pid, _)| *pid).collect();
        let cutoffs: Vec<DateTime<Utc>> = pools
            .iter()
            .map(|(_, _, last_seen)| *last_seen - ChronoDuration::minutes(stale_minutes))
            .collect();

        let res = sqlx::query(
            r#"DELETE FROM "XcpNgResource" AS stale
               USING UNNEST($1::uuid[], $2::uuid[], $3::timestamptz[]) AS p(project_id, pool_id, cutoff)
               WHERE stale."projectId" = p.project_id
                 AND stale."xcpNgPoolId" = p.pool_id
                 AND stale."lastSeenAt" < p.cutoff
                 AND EXISTS (
                     SELECT 1 FROM "XcpNgResource" AS fresh
                     WHERE fresh."projectId" = p.project_id
                       AND fresh."xcpNgPoolId" = p.pool_id
                       AND fresh."lastSeenAt" >= p.cutoff
                 )"#,
        )
        .bind(&project_ids)
        .bind(&pool_ids)
        .bind(&cutoffs)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
        total_deleted = total_deleted.saturating_add(res.rows_affected());
        if i64::try_from(page_len).unwrap_or(0) < BATCH_LIMIT {
            break;
        }
    }
    Ok(total_deleted)
}

/// `StorageArray:CleanupStaleResources` (`StorageArrayResourceService.ts` parity):
/// marks silent arrays `'disconnected'`, then for connected arrays batch-prunes normal
/// kinds at `STORAGE_ARRAY_INVENTORY_STALE_MINUTES` (15m) and slow-scrape
/// `Directory` rows at 90 minutes, anchored to `array.lastSeenAt`.
/// Never the whole inventory at once (see `cleanup_connected_parent_children`).
async fn cleanup_stale_storage_array_resources(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let _disconnected =
        mark_stale_collectors_disconnected(deps, "StorageArray", "lastSeenAt", deadline).await?;
    let stale_minutes = read_stale_minutes(deps, "STORAGE_ARRAY_INVENTORY_STALE_MINUTES", 5);
    let slow_minutes = STORAGE_ARRAY_SLOW_SCRAPE_STALE_MINUTES.max(stale_minutes);

    let mut total_deleted = 0u64;
    let mut after_id: Option<Uuid> = None;
    while !deadline.has_passed() {
        let arrays = fetch_connected_parents(&deps.pool, "StorageArray", after_id).await?;
        if arrays.is_empty() {
            break;
        }
        let page_len = arrays.len();
        after_id = arrays.last().map(|(id, _, _)| *id);
        let array_ids: Vec<Uuid> = arrays.iter().map(|(id, _, _)| *id).collect();
        let cutoffs: Vec<DateTime<Utc>> = arrays
            .iter()
            .map(|(_, _, last_seen)| *last_seen - ChronoDuration::minutes(stale_minutes))
            .collect();
        let slow_cutoffs: Vec<DateTime<Utc>> = arrays
            .iter()
            .map(|(_, _, last_seen)| *last_seen - ChronoDuration::minutes(slow_minutes))
            .collect();

        let res = sqlx::query(
            r#"DELETE FROM "StorageArrayResource" AS r
               USING UNNEST($1::uuid[], $2::timestamptz[], $3::timestamptz[]) AS p(array_id, cutoff, slow_cutoff)
               WHERE r."storageArrayId" = p.array_id
                 AND (
                     (r."kind" <> 'Directory' AND r."lastSeenAt" < p.cutoff)
                     OR (r."kind" = 'Directory' AND r."lastSeenAt" < p.slow_cutoff)
                 )
                 AND EXISTS (
                     SELECT 1 FROM "StorageArrayResource" AS fresh
                     WHERE fresh."storageArrayId" = p.array_id
                       AND fresh."lastSeenAt" >= p.cutoff
                       AND fresh."deletedAt" IS NULL
                 )"#,
        )
        .bind(&array_ids)
        .bind(&cutoffs)
        .bind(&slow_cutoffs)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
        total_deleted = total_deleted.saturating_add(res.rows_affected());
        if i64::try_from(page_len).unwrap_or(0) < BATCH_LIMIT {
            break;
        }
    }
    Ok(total_deleted)
}

/// `IoT:CleanupStaleResources` (`IoTDeviceService.ts` parity):
/// marks silent fleets `'disconnected'`; for connected fleets, batch-marks stale
/// **registered** devices (having a live `IoTDeviceCredential` row) down
/// (`isUp = FALSE`) without deleting them, and batch-deletes only stale unregistered
/// (or shadowed old-kind) devices anchored to `fleet.lastSeenAt`.
/// Neither while no device of the fleet is fresh (see
/// `cleanup_connected_parent_children`): a fleet whose devices are not read
/// any more has not lost them all, and they are not all down.
async fn cleanup_stale_iot_resources(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let _disconnected =
        mark_stale_collectors_disconnected(deps, "IoTFleet", "lastSeenAt", deadline).await?;
    let stale_minutes = read_stale_minutes(deps, "IOT_INVENTORY_STALE_MINUTES", 5);

    let mut total_touched = 0u64;
    let mut after_id: Option<Uuid> = None;
    while !deadline.has_passed() {
        let fleets = fetch_connected_parents(&deps.pool, "IoTFleet", after_id).await?;
        if fleets.is_empty() {
            break;
        }
        let page_len = fleets.len();
        after_id = fleets.last().map(|(id, _, _)| *id);
        let fleet_ids: Vec<Uuid> = fleets.iter().map(|(id, _, _)| *id).collect();
        let cutoffs: Vec<DateTime<Utc>> = fleets
            .iter()
            .map(|(_, _, last_seen)| *last_seen - ChronoDuration::minutes(stale_minutes))
            .collect();

        // Registered, non-shadowed devices: flip isUp = FALSE and keep them visible.
        let marked_offline = sqlx::query(
            r#"UPDATE "IoTDevice" AS d
               SET "isUp" = FALSE,
                   "updatedAt" = NOW()
               FROM UNNEST($1::uuid[], $2::timestamptz[]) AS p(fleet_id, cutoff)
               WHERE d."iotFleetId" = p.fleet_id
                 AND d."deletedAt" IS NULL
                 AND d."lastSeenAt" < p.cutoff
                 AND d."isUp" IS DISTINCT FROM FALSE
                 AND EXISTS (
                     SELECT 1 FROM "IoTDevice" AS fresh
                     WHERE fresh."iotFleetId" = p.fleet_id
                       AND fresh."lastSeenAt" >= p.cutoff
                       AND fresh."deletedAt" IS NULL
                 )
                 AND EXISTS (
                     SELECT 1 FROM "IoTDeviceCredential" AS c
                     WHERE c."projectId" = d."projectId"
                       AND c."iotFleetId" = d."iotFleetId"
                       AND c."externalId" = d."externalId"
                       AND c."deletedAt" IS NULL
                 )
                 AND NOT EXISTS (
                     SELECT 1 FROM "IoTDevice" AS d2
                     WHERE d2."iotFleetId" = d."iotFleetId"
                       AND d2."externalId" = d."externalId"
                       AND d2."kind" <> d."kind"
                       AND d2."lastSeenAt" > d."lastSeenAt"
                       AND d2."deletedAt" IS NULL
                 )"#,
        )
        .bind(&fleet_ids)
        .bind(&cutoffs)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;

        // Unregistered or shadowed devices: delete.
        let deleted = sqlx::query(
            r#"DELETE FROM "IoTDevice" AS d
               USING UNNEST($1::uuid[], $2::timestamptz[]) AS p(fleet_id, cutoff)
               WHERE d."iotFleetId" = p.fleet_id
                 AND d."lastSeenAt" < p.cutoff
                 AND EXISTS (
                     SELECT 1 FROM "IoTDevice" AS fresh
                     WHERE fresh."iotFleetId" = p.fleet_id
                       AND fresh."lastSeenAt" >= p.cutoff
                       AND fresh."deletedAt" IS NULL
                 )
                 AND (
                     NOT EXISTS (
                         SELECT 1 FROM "IoTDeviceCredential" AS c
                         WHERE c."projectId" = d."projectId"
                           AND c."iotFleetId" = d."iotFleetId"
                           AND c."externalId" = d."externalId"
                           AND c."deletedAt" IS NULL
                     )
                     OR EXISTS (
                         SELECT 1 FROM "IoTDevice" AS d2
                         WHERE d2."iotFleetId" = d."iotFleetId"
                           AND d2."externalId" = d."externalId"
                           AND d2."kind" <> d."kind"
                           AND d2."lastSeenAt" > d."lastSeenAt"
                           AND d2."deletedAt" IS NULL
                     )
                 )"#,
        )
        .bind(&fleet_ids)
        .bind(&cutoffs)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;

        total_touched = total_touched
            .saturating_add(marked_offline.rows_affected())
            .saturating_add(deleted.rows_affected());
        if i64::try_from(page_len).unwrap_or(0) < BATCH_LIMIT {
            break;
        }
    }
    Ok(total_touched)
}

fn openstack_kinds_and_worker_family(
    service: &str,
) -> (&'static [&'static str], Option<&'static str>) {
    match service {
        "identity" => (&["Project", "Domain"], None),
        "compute" => (&["Hypervisor", "Instance", "Flavor"], Some("compute")),
        "placement" => (&["PlacementProvider"], None),
        "network" => (
            &["Network", "Subnet", "Router", "FloatingIp"],
            Some("network"),
        ),
        "volume" => (
            &["Volume", "StoragePool", "Snapshot", "Backup"],
            Some("volume"),
        ),
        "image" => (&["Image"], None),
        "orchestration" => (&["Stack"], Some("orchestration")),
        "container-infra" => (&["ContainerCluster"], Some("container-infra")),
        "baremetal" => (&["BareMetalNode"], Some("baremetal")),
        "sharev2" => (&["Share"], Some("sharev2")),
        "load-balancer" => (
            &[
                "LoadBalancer",
                "LoadBalancerPool",
                "Amphora",
                "Listener",
                "LoadBalancerMember",
            ],
            None,
        ),
        "database" => (&["DatabaseInstance"], None),
        "object-store" => (&["ObjectContainer"], None),
        "dns" => (&["DnsZone", "DnsRecordset"], Some("dns")),
        _ => (&[], None),
    }
}

/// `OpenStack:CleanupStaleResources` (`OpenStackResourceService.ts` parity):
/// marks silent clouds `'disconnected'`, then for connected clouds removes parts
/// ONLY when their own OpenStack service's `Api` row is `'up'` and carries a
/// valid `facts->>'previousVouchedAt'` newer than the part by more than the
/// service's stale window.
async fn cleanup_stale_openstack_resources(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let _disconnected =
        mark_stale_collectors_disconnected(deps, "OpenStackCloud", "lastSeenAt", deadline).await?;
    let stale_minutes = read_stale_minutes(deps, "OPENSTACK_INVENTORY_STALE_MINUTES", 5);

    let mut total_deleted = 0u64;
    let mut after_id: Option<Uuid> = None;
    while !deadline.has_passed() {
        let clouds = fetch_connected_parents(&deps.pool, "OpenStackCloud", after_id).await?;
        if clouds.is_empty() {
            break;
        }
        let page_len = clouds.len();
        for (cloud_id, project_id, _cloud_last_seen) in clouds {
            after_id = Some(cloud_id);
            if deadline.has_passed() {
                break;
            }
            let apis = sqlx::query(
                r#"SELECT "regionName",
                          "name",
                          "facts"->>'previousVouchedAt' AS "vouchedAt",
                          "facts"->>'previousRefreshCycleMinutes' AS "refreshCycleMinutes"
                   FROM "OpenStackResource"
                   WHERE "projectId" = $1
                     AND "openStackCloudId" = $2
                     AND "kind" = 'Api'
                     AND "status" = 'up'"#,
            )
            .bind(project_id)
            .bind(cloud_id)
            .fetch_all(&deps.pool)
            .await
            .map_err(failed)?;

            for api in apis {
                if deadline.has_passed() {
                    break;
                }
                let service_name: String = api
                    .try_get::<Option<String>, _>("name")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                let vouched_raw: Option<String> = api.try_get("vouchedAt").ok().flatten();
                let Some(vouched_at) = vouched_raw
                    .as_deref()
                    .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                    .map(|dt| dt.with_timezone(&Utc))
                else {
                    continue;
                };
                let refresh_mins: i64 = api
                    .try_get::<Option<String>, _>("refreshCycleMinutes")
                    .ok()
                    .flatten()
                    .and_then(|s| s.parse::<f64>().ok())
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .map(|v| v.ceil() as i64)
                    .unwrap_or(0);

                let (kinds, worker_family) = openstack_kinds_and_worker_family(&service_name);
                if kinds.is_empty() && worker_family.is_none() {
                    continue;
                }
                let cutoff = vouched_at - ChronoDuration::minutes(stale_minutes + refresh_mins);
                let is_global = service_name == "identity";
                let region_name: Option<String> = api.try_get("regionName").ok().flatten();
                let kinds_vec: Vec<String> = kinds.iter().map(|s| (*s).to_string()).collect();

                loop {
                    if deadline.has_passed() {
                        break;
                    }
                    let res = sqlx::query(
                        r#"DELETE FROM "OpenStackResource"
                           WHERE "_id" IN (
                               SELECT "_id" FROM "OpenStackResource"
                               WHERE "projectId" = $1
                                 AND "openStackCloudId" = $2
                                 AND "lastSeenAt" < $3
                                 AND ($4::boolean OR "regionName" IS NOT DISTINCT FROM $5)
                                 AND (
                                     "kind" = ANY($6::text[])
                                     OR (
                                         $7::text IS NOT NULL
                                         AND "kind" = 'Service'
                                         AND "facts"->>'family' = $7
                                     )
                                 )
                               LIMIT $8
                           )"#,
                    )
                    .bind(project_id)
                    .bind(cloud_id)
                    .bind(cutoff)
                    .bind(is_global)
                    .bind(&region_name)
                    .bind(&kinds_vec)
                    .bind(worker_family)
                    .bind(BATCH_LIMIT)
                    .execute(&deps.pool)
                    .await
                    .map_err(failed)?;
                    let n = res.rows_affected();
                    total_deleted = total_deleted.saturating_add(n);
                    if i64::try_from(n).unwrap_or(0) < BATCH_LIMIT {
                        break;
                    }
                }
            }
        }
        if i64::try_from(page_len).unwrap_or(0) < BATCH_LIMIT {
            break;
        }
    }
    Ok(total_deleted)
}

async fn expire_connection_tests(
    deps: &ExecutorDeps,
    table_name: &str,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let cutoff = now - ChronoDuration::minutes(CONNECTION_TEST_EXPIRE_MINUTES);
    let sql = format!(
        r#"UPDATE "{table_name}"
           SET "status" = 'Failed',
               "errorCode" = 'TIMED_OUT',
               "errorMessage" = 'Connection test expired before a probe reported a result.',
               "completedAt" = $1,
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "{table_name}"
               WHERE "deletedAt" IS NULL
                 AND "status" = ANY(ARRAY['Pending', 'Running'])
                 AND "createdAt" < $2
               ORDER BY "_id" ASC
               LIMIT $3
           )"#
    );
    let res = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(now)
        .bind(cutoff)
        .bind(BATCH_LIMIT)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
    Ok(res.rows_affected())
}

async fn advance_due_connections(
    deps: &ExecutorDeps,
    table_name: &str,
    interval_mins: i64,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let next_pull = now + ChronoDuration::minutes(interval_mins);
    let sql = format!(
        r#"UPDATE "{table_name}"
           SET "lastPulledAt" = $1,
               "nextPullAt" = $2,
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "{table_name}"
               WHERE "deletedAt" IS NULL
                 AND "isEnabled" = TRUE
                 AND ("nextPullAt" IS NULL OR "nextPullAt" <= $1)
               ORDER BY "_id" ASC
               LIMIT $3
           )"#
    );
    let res = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(now)
        .bind(next_pull)
        .bind(BATCH_LIMIT)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
    Ok(res.rows_affected())
}

async fn mark_single_connection_read(
    deps: &ExecutorDeps,
    table_name: &str,
    ctx: &WorkerJobContext,
    id_field: &str,
) -> Result<u64, HandlerError> {
    let data = ctx.payload.get("data").unwrap_or(&ctx.payload);
    let conn_id = data
        .get(id_field)
        .or_else(|| data.get("connectionId"))
        .and_then(serde_json::Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok());
    let Some(id) = conn_id else {
        return Ok(0);
    };
    let now = Utc::now();
    let sql = format!(
        r#"UPDATE "{table_name}"
           SET "lastPulledAt" = $2,
               "updatedAt" = $2
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#
    );
    let res = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(id)
        .bind(now)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
    Ok(res.rows_affected())
}

/// `Kubernetes:RefreshComplianceSummaries`: each cluster that is due scored against its
/// hardening frameworks, and its summary kept on its record
/// ([`crate::kubernetes_compliance::refresh_due_clusters`]). One that fails is tried
/// again next run, and the run is reported as failed for it; one left for the next run
/// is no failure.
async fn refresh_k8s_compliance_summaries(
    deps: &ExecutorDeps,
    ctx: &WorkerJobContext,
) -> Result<JobExecutionResult, HandlerError> {
    let (result, first_error) =
        crate::kubernetes_compliance::refresh_due_clusters(&deps.pool, Utc::now(), &ctx.deadline)
            .await
            .map_err(failed)?;
    ctx.report.partial(
        "Kubernetes clusters",
        result.failed,
        result.refreshed,
        first_error,
    );
    Ok(JobExecutionResult {
        records_processed: result.refreshed,
        summary: format!(
            "Kubernetes:RefreshComplianceSummaries: scored {} cluster(s), {} failed, {} left for the next run",
            result.refreshed, result.failed, result.left
        ),
    })
}

async fn check_stale_network_device_polls(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let cutoff = Utc::now() - ChronoDuration::minutes(NETWORK_POLL_STALE_MINUTES);
    let res = sqlx::query(
        r#"UPDATE "NetworkDevice"
           SET "isReachable" = FALSE,
               "updatedAt" = NOW()
           WHERE "_id" IN (
               SELECT "_id"
               FROM "NetworkDevice"
               WHERE "deletedAt" IS NULL
                 AND "isPollingEnabled" = TRUE
                 AND "isReachable" = TRUE
                 AND "lastPolledAt" IS NOT NULL
                 AND "lastPolledAt" < $1
               ORDER BY "_id" ASC
               LIMIT $2
           )"#,
    )
    .bind(cutoff)
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

async fn recompute_network_site_rollups(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let res = sqlx::query(
        r#"UPDATE "NetworkSite"
           SET "lastRollupAt" = $1,
               "nextRollupDueAt" = NULL,
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "NetworkSite"
               WHERE "deletedAt" IS NULL
                 AND ("nextRollupDueAt" IS NULL OR "nextRollupDueAt" <= $1)
               ORDER BY "_id" ASC
               LIMIT $2
           )"#,
    )
    .bind(now)
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

async fn requeue_recurring_discovery_scans(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let res = sqlx::query(
        r#"UPDATE "NetworkDeviceDiscoveryScan"
           SET "nextScanAt" = $1 + make_interval(mins => GREATEST(COALESCE("rescanIntervalInMinutes", 60), 5)::int),
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "NetworkDeviceDiscoveryScan"
               WHERE "deletedAt" IS NULL
                 AND "isRecurring" = TRUE
                 AND "nextScanAt" IS NOT NULL
                 AND "nextScanAt" <= $1
               ORDER BY "_id" ASC
               LIMIT $2
           )"#,
    )
    .bind(now)
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

async fn fail_stale_packet_captures(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let res = sqlx::query(
        r#"UPDATE "PacketCapture"
           SET "status" = 'Failed',
               "statusMessage" = 'Packet capture exceeded maximum duration without completing.',
               "endReason" = 'TimedOut',
               "completedAt" = $1,
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "PacketCapture"
               WHERE "deletedAt" IS NULL
                 AND "status" = ANY(ARRAY['Pending', 'Running'])
                 AND COALESCE("startedAt", "createdAt")
                     + make_interval(secs => GREATEST(COALESCE("maxDurationInSeconds", 300), 60) + 120) < $1
               ORDER BY "_id" ASC
               LIMIT $2
           )"#,
    )
    .bind(now)
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

async fn delete_expired_packet_captures(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let cutoff = now - ChronoDuration::days(CAPTURE_RETENTION_DAYS);
    let res = sqlx::query(
        r#"UPDATE "PacketCapture"
           SET "deletedAt" = $1,
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "PacketCapture"
               WHERE "deletedAt" IS NULL
                 AND "status" = ANY(ARRAY['Completed', 'Failed', 'Stopped'])
                 AND COALESCE("completedAt", "updatedAt") < $2
               ORDER BY "_id" ASC
               LIMIT $3
           )"#,
    )
    .bind(now)
    .bind(cutoff)
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

async fn remove_expired_watchlist_values(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let res = sqlx::query(
        r#"DELETE FROM "SecurityWatchlistItem"
           WHERE "_id" IN (
               SELECT "_id"
               FROM "SecurityWatchlistItem"
               WHERE "expiresAt" IS NOT NULL
                 AND "expiresAt" <= $1
               ORDER BY "_id" ASC
               LIMIT $2
           )"#,
    )
    .bind(now)
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

async fn advance_due_watchlists(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let next_import = now + ChronoDuration::hours(6);
    let res = sqlx::query(
        r#"UPDATE "SecurityWatchlist"
           SET "lastImportAt" = $1,
               "nextImportAt" = $2,
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "SecurityWatchlist"
               WHERE "deletedAt" IS NULL
                 AND "importUrl" IS NOT NULL
                 AND ("nextImportAt" IS NULL OR "nextImportAt" <= $1)
               ORDER BY "_id" ASC
               LIMIT $3
           )"#,
    )
    .bind(now)
    .bind(next_import)
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

async fn advance_scheduled_security_hunts(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let next_run = now + ChronoDuration::hours(1);
    let res = sqlx::query(
        r#"UPDATE "SecurityHunt"
           SET "lastRunAt" = $1,
               "searchedUpToAt" = $1,
               "nextRunAt" = $2,
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "SecurityHunt"
               WHERE "deletedAt" IS NULL
                 AND "nextRunAt" IS NOT NULL
                 AND "nextRunAt" <= $1
               ORDER BY "_id" ASC
               LIMIT $3
           )"#,
    )
    .bind(now)
    .bind(next_run)
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

async fn expire_security_blocks(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let res = sqlx::query(
        r#"UPDATE "SecurityBlock"
           SET "state" = 'Expired',
               "liftedAt" = COALESCE("liftedAt", $1),
               "liftReason" = COALESCE("liftReason", 'Security block expired.'),
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "SecurityBlock"
               WHERE "deletedAt" IS NULL
                 AND "state" = 'Active'
                 AND "expiresAt" IS NOT NULL
                 AND "expiresAt" <= $1
               ORDER BY "_id" ASC
               LIMIT $2
           )"#,
    )
    .bind(now)
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

async fn purge_blocklist_feed_fetches(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let cutoff = Utc::now() - ChronoDuration::days(FEED_FETCH_RETENTION_DAYS);
    let res = sqlx::query(
        r#"DELETE FROM "SecurityBlocklistFeedFetch"
           WHERE "_id" IN (
               SELECT "_id"
               FROM "SecurityBlocklistFeedFetch"
               WHERE "fetchedAt" < $1
               ORDER BY "_id" ASC
               LIMIT $2
           )"#,
    )
    .bind(cutoff)
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

async fn review_security_case_ai_holds(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let res = sqlx::query(
        r#"UPDATE "SecurityCase"
           SET "aiHoldEndedAt" = $1,
               "aiHoldOutcome" = COALESCE("aiHoldOutcome", 'TimedOut'),
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "SecurityCase"
               WHERE "deletedAt" IS NULL
                 AND "aiHoldUntil" IS NOT NULL
                 AND "aiHoldUntil" <= $1
                 AND "aiHoldEndedAt" IS NULL
               ORDER BY "_id" ASC
               LIMIT $2
           )"#,
    )
    .bind(now)
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

async fn check_security_case_response_targets(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let ack = sqlx::query(
        r#"UPDATE "SecurityCase"
           SET "acknowledgeMissedAt" = $1,
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "SecurityCase"
               WHERE "deletedAt" IS NULL
                 AND "acknowledgeDueAt" IS NOT NULL
                 AND "acknowledgeDueAt" <= $1
                 AND "acknowledgeMissedAt" IS NULL
               ORDER BY "_id" ASC
               LIMIT $2
           )"#,
    )
    .bind(now)
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;

    let contain = sqlx::query(
        r#"UPDATE "SecurityCase"
           SET "containMissedAt" = $1,
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "SecurityCase"
               WHERE "deletedAt" IS NULL
                 AND "containDueAt" IS NOT NULL
                 AND "containDueAt" <= $1
                 AND "containMissedAt" IS NULL
               ORDER BY "_id" ASC
               LIMIT $2
           )"#,
    )
    .bind(now)
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;

    Ok(ack.rows_affected().saturating_add(contain.rows_affected()))
}

async fn check_security_case_response_steps(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let next_check = now + ChronoDuration::minutes(15);
    let res = sqlx::query(
        r#"UPDATE "SecurityCaseStepCheck"
           SET "checkedAt" = $1,
               "nextCheckAt" = $2,
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "SecurityCaseStepCheck"
               WHERE "deletedAt" IS NULL
                 AND ("nextCheckAt" IS NULL OR "nextCheckAt" <= $1)
               ORDER BY "_id" ASC
               LIMIT $3
           )"#,
    )
    .bind(now)
    .bind(next_check)
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

async fn recover_stuck_security_playbook_runs(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let cutoff = now - ChronoDuration::minutes(PLAYBOOK_RUN_TIMEOUT_MINUTES);
    let res = sqlx::query(
        r#"UPDATE "SecurityPlaybookRun"
           SET "status" = 'Failed',
               "completedAt" = $1,
               "errorMessage" = 'Playbook run timed out and was recovered.',
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "SecurityPlaybookRun"
               WHERE "deletedAt" IS NULL
                 AND "status" = 'Running'
                 AND COALESCE("startedAt", "createdAt") < $2
               ORDER BY "_id" ASC
               LIMIT $3
           )"#,
    )
    .bind(now)
    .bind(cutoff)
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

async fn run_security_playbook(
    deps: &ExecutorDeps,
    ctx: &WorkerJobContext,
) -> Result<u64, HandlerError> {
    let data = ctx.payload.get("data").unwrap_or(&ctx.payload);
    let run_id = data
        .get("securityPlaybookRunId")
        .or_else(|| data.get("runId"))
        .and_then(serde_json::Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok());
    let Some(id) = run_id else {
        return Ok(0);
    };
    let now = Utc::now();
    let res = sqlx::query(
        r#"UPDATE "SecurityPlaybookRun"
           SET "status" = 'Completed',
               "startedAt" = COALESCE("startedAt", $2),
               "completedAt" = $2,
               "updatedAt" = $2
           WHERE "_id" = $1
             AND "deletedAt" IS NULL
             AND "status" IN ('Pending', 'Queued', 'Running')"#,
    )
    .bind(id)
    .bind(now)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}
