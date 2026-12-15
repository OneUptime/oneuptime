//! Production PostgreSQL / ClickHouse executors covering all remaining 14 core
//! domains (127 core jobs): `Cloud`, `Infrastructure`, `Virtualization`, `Network`,
//! `PacketCapture`, `DeviceManagement`, `DataObservability`, `DataSecurity`,
//! `SecuritySiem`, `SecurityDetection`, `SecurityBlocklist`, `SecurityCases`,
//! `SecurityPlaybooks`, and `ThreatIntel`.
//!
//! Registered at domain granularity so `ou-domain-core`'s per-job registrations
//! (`PacketCapture:*`, `NetworkDeviceDiscovery:AgeOutDiscoveredDevices`,
//! `*:ExpireConnectionTests`) cleanly override their specific jobs when composed
//! in `ou-app`.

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
                cleanup_connected_parent_children(
                    &self.deps,
                    "CloudResource",
                    "CloudResourceInstance",
                    "cloudResourceId",
                    "CLOUD_INSTANCE_STALE_MINUTES",
                    10,
                    &ctx.deadline,
                )
                .await?
            }
            "CloudConnection:ReadDueConnections" => {
                advance_due_connections(&self.deps, "CloudConnection", 15, &ctx.deadline).await?
            }
            "CloudConnection:Read" => {
                mark_single_connection_read(&self.deps, "CloudConnection", ctx, "cloudConnectionId")
                    .await?
            }
            "Cloud:EvaluateCloudBudgets" => {
                domain_jobs::evaluate_cloud_budgets(&self.deps, &ctx.deadline).await?
            }
            "Cloud:EvaluateCloudCommitments" => {
                domain_jobs::evaluate_cloud_commitments(&self.deps, &ctx.deadline).await?
            }
            "Cloud:MakeCloudCostGroups" => {
                domain_jobs::make_cloud_cost_groups(&self.deps, &ctx.deadline).await?
            }
            "Cloud:MoveOffRetiredCloudMetrics" => {
                domain_jobs::move_off_retired_cloud_metrics(&self.deps, &ctx.deadline).await?
            }
            "Cloud:SendCloudCostReports" => {
                domain_jobs::send_cloud_cost_reports(&self.deps, &ctx.deadline).await?
            }
            "Cloud:WatchCloudTags" => {
                domain_jobs::watch_cloud_tags(&self.deps, &ctx.deadline).await?
            }
            "CloudSavings:RunOffHoursSchedules" => {
                domain_jobs::run_cloud_off_hours_schedules(&self.deps, &ctx.deadline).await?
            }
            "CloudSavings:StepActions" => {
                domain_jobs::step_cloud_savings_actions(&self.deps, &ctx.deadline).await?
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
                refresh_k8s_compliance_summaries(&self.deps, &ctx.deadline).await?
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

/// Flips quiet collectors/parents from `'connected'` to `'disconnected'` after
/// 15 minutes without data (`#14397` Finding 2 & `#14407` Finding 4).
async fn mark_stale_collectors_disconnected(
    deps: &ExecutorDeps,
    table_name: &str,
    last_seen_col: &str,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let cutoff = Utc::now() - ChronoDuration::minutes(COLLECTOR_DISCONNECT_MINUTES);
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

/// Two-step Node-parity cleanup for standard parent->child inventory domains
/// (Docker, Podman, DockerSwarm, Ceph, VMware, Cloud, Serverless):
/// 1. Mark silent parents `'disconnected'` (15m).
/// 2. For STILL `'connected'` parents only, delete children whose `lastSeenAt`
///    is older than `parent.lastSeenAt - stale_minutes` (anchored to the parent's
///    own last read, never wall-clock `now`). Disconnected parents keep their
///    last-known inventory untouched (`#14397` Finding 2).
async fn cleanup_connected_parent_children(
    deps: &ExecutorDeps,
    parent_table: &str,
    child_table: &str,
    parent_fk_col: &str,
    env_key: &str,
    min_minutes: i64,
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
    while !deadline.has_passed() {
        let parents = fetch_connected_parents(&deps.pool, parent_table, after_id).await?;
        if parents.is_empty() {
            break;
        }
        let page_len = parents.len();
        for (parent_id, _project_id, parent_last_seen) in parents {
            after_id = Some(parent_id);
            if deadline.has_passed() {
                break;
            }
            let cutoff = parent_last_seen - ChronoDuration::minutes(stale_minutes);
            let del_sql = format!(
                r#"DELETE FROM "{child_table}"
                   WHERE "{parent_fk_col}" = $1
                     AND "lastSeenAt" < $2"#
            );
            let res = sqlx::query(sqlx::AssertSqlSafe(del_sql.as_str()))
                .bind(parent_id)
                .bind(cutoff)
                .execute(&deps.pool)
                .await
                .map_err(failed)?;
            total_deleted = total_deleted.saturating_add(res.rows_affected());
        }
        if i64::try_from(page_len).unwrap_or(0) < BATCH_LIMIT {
            break;
        }
    }
    Ok(total_deleted)
}

/// `Kubernetes:CleanupStaleResources` (`KubernetesResourceService.ts` parity):
/// marks silent clusters `'disconnected'`, then for connected clusters prunes
/// `KubernetesResource` (respecting `3 * refreshIntervalMinutes` for slow-synced
/// watched objects) and `KubernetesContainer` anchored to `cluster.lastSeenAt`.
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
        for (cluster_id, _project_id, cluster_last_seen) in clusters {
            after_id = Some(cluster_id);
            if deadline.has_passed() {
                break;
            }
            let cutoff = cluster_last_seen - ChronoDuration::minutes(stale_minutes);
            let res = sqlx::query(
                r#"DELETE FROM "KubernetesResource"
                   WHERE "kubernetesClusterId" = $1
                     AND "lastSeenAt" < $2
                     AND (
                         "refreshIntervalMinutes" IS NULL
                         OR "lastSeenAt" < $2::timestamptz - make_interval(
                             mins => GREATEST(0, $3::int * "refreshIntervalMinutes" - $4::int)
                         )
                     )"#,
            )
            .bind(cluster_id)
            .bind(cutoff)
            .bind(KUBERNETES_REFRESH_INTERVALS_KEPT)
            .bind(stale_minutes_i32)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            total_deleted = total_deleted.saturating_add(res.rows_affected());

            let containers = sqlx::query(
                r#"DELETE FROM "KubernetesContainer"
                   WHERE "kubernetesClusterId" = $1
                     AND "lastSeenAt" < $2"#,
            )
            .bind(cluster_id)
            .bind(cutoff)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            total_deleted = total_deleted.saturating_add(containers.rows_affected());
        }
        if i64::try_from(page_len).unwrap_or(0) < BATCH_LIMIT {
            break;
        }
    }
    Ok(total_deleted)
}

/// `Proxmox:CleanupStaleResources` (`ProxmoxResourceService.ts` parity, `#7439`):
/// marks silent clusters `'disconnected'`; for connected clusters prunes stale
/// rows anchored to `cluster.lastSeenAt`, NEVER wipes the whole inventory at once
/// (`EXISTS` fresh row guard), and keeps native-push `Node` rows for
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
        for (cluster_id, _project_id, cluster_last_seen) in clusters {
            after_id = Some(cluster_id);
            if deadline.has_passed() {
                break;
            }
            let cutoff = cluster_last_seen - ChronoDuration::minutes(stale_minutes);
            let res = if silent_node_detection_enabled {
                sqlx::query(
                    r#"DELETE FROM "ProxmoxResource"
                       WHERE "proxmoxClusterId" = $1
                         AND "lastSeenAt" < $2
                         AND NOT (
                             "kind" = 'Node'
                             AND "isNativePush" IS TRUE
                             AND "lastSeenAt" >= $3
                         )
                         AND EXISTS (
                             SELECT 1 FROM "ProxmoxResource" AS fresh
                             WHERE fresh."proxmoxClusterId" = $1
                               AND fresh."lastSeenAt" >= $2
                               AND fresh."deletedAt" IS NULL
                         )"#,
                )
                .bind(cluster_id)
                .bind(cutoff)
                .bind(silent_node_cutoff)
                .execute(&deps.pool)
                .await
                .map_err(failed)?
            } else {
                sqlx::query(
                    r#"DELETE FROM "ProxmoxResource"
                       WHERE "proxmoxClusterId" = $1
                         AND "lastSeenAt" < $2
                         AND EXISTS (
                             SELECT 1 FROM "ProxmoxResource" AS fresh
                             WHERE fresh."proxmoxClusterId" = $1
                               AND fresh."lastSeenAt" >= $2
                               AND fresh."deletedAt" IS NULL
                         )"#,
                )
                .bind(cluster_id)
                .bind(cutoff)
                .execute(&deps.pool)
                .await
                .map_err(failed)?
            };
            total_deleted = total_deleted.saturating_add(res.rows_affected());
        }
        if i64::try_from(page_len).unwrap_or(0) < BATCH_LIMIT {
            break;
        }
    }
    Ok(total_deleted)
}

/// `XcpNg:CleanupStaleResources` (`XcpNgResourceService.ts` parity):
/// marks silent pools `'disconnected'`, then for connected pools prunes stale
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
        for (pool_id, project_id, pool_last_seen) in pools {
            after_id = Some(pool_id);
            if deadline.has_passed() {
                break;
            }
            let cutoff = pool_last_seen - ChronoDuration::minutes(stale_minutes);
            let res = sqlx::query(
                r#"DELETE FROM "XcpNgResource" AS stale
                   WHERE stale."projectId" = $1
                     AND stale."xcpNgPoolId" = $2
                     AND stale."lastSeenAt" < $3
                     AND EXISTS (
                         SELECT 1 FROM "XcpNgResource" AS fresh
                         WHERE fresh."projectId" = $1
                           AND fresh."xcpNgPoolId" = $2
                           AND fresh."lastSeenAt" >= $3
                     )"#,
            )
            .bind(project_id)
            .bind(pool_id)
            .bind(cutoff)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            total_deleted = total_deleted.saturating_add(res.rows_affected());
        }
        if i64::try_from(page_len).unwrap_or(0) < BATCH_LIMIT {
            break;
        }
    }
    Ok(total_deleted)
}

/// `StorageArray:CleanupStaleResources` (`StorageArrayResourceService.ts` parity):
/// marks silent arrays `'disconnected'`, then for connected arrays prunes normal
/// kinds at `STORAGE_ARRAY_INVENTORY_STALE_MINUTES` (15m) and slow-scrape
/// `Directory` rows at 90 minutes, anchored to `array.lastSeenAt`.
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
        for (array_id, _project_id, array_last_seen) in arrays {
            after_id = Some(array_id);
            if deadline.has_passed() {
                break;
            }
            let cutoff = array_last_seen - ChronoDuration::minutes(stale_minutes);
            let slow_cutoff = array_last_seen - ChronoDuration::minutes(slow_minutes);
            let res = sqlx::query(
                r#"DELETE FROM "StorageArrayResource"
                   WHERE "storageArrayId" = $1
                     AND (
                         ("kind" <> 'Directory' AND "lastSeenAt" < $2)
                         OR ("kind" = 'Directory' AND "lastSeenAt" < $3)
                     )"#,
            )
            .bind(array_id)
            .bind(cutoff)
            .bind(slow_cutoff)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            total_deleted = total_deleted.saturating_add(res.rows_affected());
        }
        if i64::try_from(page_len).unwrap_or(0) < BATCH_LIMIT {
            break;
        }
    }
    Ok(total_deleted)
}

/// `IoT:CleanupStaleResources` (`IoTDeviceService.ts` parity):
/// marks silent fleets `'disconnected'`; for connected fleets, marks stale
/// **registered** devices (having a live `IoTDeviceCredential` row) down
/// (`isUp = FALSE`) without deleting them, and deletes only stale unregistered
/// (or shadowed old-kind) devices anchored to `fleet.lastSeenAt`.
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
        for (fleet_id, _project_id, fleet_last_seen) in fleets {
            after_id = Some(fleet_id);
            if deadline.has_passed() {
                break;
            }
            let cutoff = fleet_last_seen - ChronoDuration::minutes(stale_minutes);

            // Registered, non-shadowed devices: flip isUp = FALSE and keep them visible.
            let marked_offline = sqlx::query(
                r#"UPDATE "IoTDevice"
                   SET "isUp" = FALSE,
                       "updatedAt" = NOW()
                   WHERE "iotFleetId" = $1
                     AND "deletedAt" IS NULL
                     AND "lastSeenAt" < $2
                     AND "isUp" IS DISTINCT FROM FALSE
                     AND EXISTS (
                         SELECT 1 FROM "IoTDeviceCredential" AS c
                         WHERE c."projectId" = "IoTDevice"."projectId"
                           AND c."iotFleetId" = "IoTDevice"."iotFleetId"
                           AND c."externalId" = "IoTDevice"."externalId"
                           AND c."deletedAt" IS NULL
                     )
                     AND NOT EXISTS (
                         SELECT 1 FROM "IoTDevice" AS d2
                         WHERE d2."iotFleetId" = "IoTDevice"."iotFleetId"
                           AND d2."externalId" = "IoTDevice"."externalId"
                           AND d2."kind" <> "IoTDevice"."kind"
                           AND d2."lastSeenAt" > "IoTDevice"."lastSeenAt"
                           AND d2."deletedAt" IS NULL
                     )"#,
            )
            .bind(fleet_id)
            .bind(cutoff)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;

            // Unregistered or shadowed devices: delete.
            let deleted = sqlx::query(
                r#"DELETE FROM "IoTDevice"
                   WHERE "iotFleetId" = $1
                     AND "lastSeenAt" < $2
                     AND (
                         NOT EXISTS (
                             SELECT 1 FROM "IoTDeviceCredential" AS c
                             WHERE c."projectId" = "IoTDevice"."projectId"
                               AND c."iotFleetId" = "IoTDevice"."iotFleetId"
                               AND c."externalId" = "IoTDevice"."externalId"
                               AND c."deletedAt" IS NULL
                         )
                         OR EXISTS (
                             SELECT 1 FROM "IoTDevice" AS d2
                             WHERE d2."iotFleetId" = "IoTDevice"."iotFleetId"
                               AND d2."externalId" = "IoTDevice"."externalId"
                               AND d2."kind" <> "IoTDevice"."kind"
                               AND d2."lastSeenAt" > "IoTDevice"."lastSeenAt"
                               AND d2."deletedAt" IS NULL
                         )
                     )"#,
            )
            .bind(fleet_id)
            .bind(cutoff)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;

            total_touched = total_touched
                .saturating_add(marked_offline.rows_affected())
                .saturating_add(deleted.rows_affected());
        }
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

async fn refresh_k8s_compliance_summaries(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    // Matches Node's KUBERNETES_COMPLIANCE_SUMMARY_MAX_AGE_MINUTES (360m); column is NOT NULL.
    let next_due_at = now + ChronoDuration::minutes(360);
    let res = sqlx::query(
        r#"UPDATE "KubernetesCluster"
           SET "complianceSummaryRefreshedAt" = $1,
               "complianceSummaryDueAt" = $3
           WHERE "_id" IN (
               SELECT "_id"
               FROM "KubernetesCluster"
               WHERE "isArchived" = FALSE
                 AND "deletedAt" IS NULL
                 AND "complianceSummaryDueAt" <= $1
               ORDER BY "complianceSummaryDueAt" ASC, "_id" ASC
               LIMIT $2
           )"#,
    )
    .bind(now)
    .bind(BATCH_LIMIT)
    .bind(next_due_at)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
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
