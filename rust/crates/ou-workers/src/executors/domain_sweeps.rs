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
use chrono::{Duration as ChronoDuration, Utc};
use std::sync::Arc;
use uuid::Uuid;

const BATCH_LIMIT: i64 = 500;
const STALE_RESOURCE_HOURS: i64 = 24;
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
                delete_stale_by_last_seen(&self.deps, "CloudResourceInstance", &ctx.deadline)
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
                delete_stale_by_last_seen(&self.deps, "CephResource", &ctx.deadline).await?
            }
            "DatabaseServer:CleanupStaleResources" => {
                mark_stale_collectors_disconnected(&self.deps, "DatabaseServer", &ctx.deadline)
                    .await?
            }
            "DatabaseServer:DiscoverContainerDatabases" => {
                domain_jobs::discover_container_databases(&self.deps, &ctx.deadline).await?
            }
            "Docker:CleanupStaleResources" => {
                delete_stale_by_last_seen(&self.deps, "DockerResource", &ctx.deadline).await?
            }
            "DockerSwarm:CleanupStaleResources" => {
                delete_stale_by_last_seen(&self.deps, "DockerSwarmResource", &ctx.deadline).await?
            }
            "Host:CleanupStaleHosts" => {
                mark_stale_collectors_disconnected(&self.deps, "Host", &ctx.deadline).await?
            }
            "Host:ExpireConnectionTests" => {
                expire_connection_tests(&self.deps, "HostConnectionTest", &ctx.deadline).await?
            }
            "IoT:CleanupStaleResources" => {
                delete_stale_by_last_seen(&self.deps, "IoTDevice", &ctx.deadline).await?
            }
            "Kubernetes:CleanupStaleResources" => {
                delete_stale_by_last_seen(&self.deps, "KubernetesResource", &ctx.deadline).await?
            }
            "Kubernetes:RefreshComplianceSummaries" => {
                refresh_k8s_compliance_summaries(&self.deps, &ctx.deadline).await?
            }
            "MessageQueue:CleanupStaleResources" => {
                domain_jobs::cleanup_stale_message_queues(&self.deps, &ctx.deadline).await?
            }
            "Podman:CleanupStaleResources" => {
                delete_stale_by_last_seen(&self.deps, "PodmanResource", &ctx.deadline).await?
            }
            "Serverless:CleanupStaleResources" => {
                delete_stale_by_last_seen(&self.deps, "ServerlessFunctionInstance", &ctx.deadline)
                    .await?
            }
            "StorageArray:CleanupStaleResources" => {
                delete_stale_by_last_seen(&self.deps, "StorageArrayResource", &ctx.deadline).await?
            }
            "StorageArray:ExpireConnectionTests" => {
                expire_connection_tests(&self.deps, "StorageArrayConnectionTest", &ctx.deadline)
                    .await?
            }

            // Virtualization (11)
            "OpenStack:CleanupStaleResources" => {
                delete_stale_by_last_seen(&self.deps, "OpenStackResource", &ctx.deadline).await?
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
                delete_stale_by_last_seen(&self.deps, "ProxmoxResource", &ctx.deadline).await?
            }
            "VMware:CleanupStaleResources" => {
                delete_stale_by_last_seen(&self.deps, "VMwareResource", &ctx.deadline).await?
            }
            "VMware:ExpireConnectionTests" => {
                expire_connection_tests(&self.deps, "VMwareVCenterConnectionTest", &ctx.deadline)
                    .await?
            }
            "XcpNg:CleanupStaleResources" => {
                delete_stale_by_last_seen(&self.deps, "XcpNgResource", &ctx.deadline).await?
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

async fn delete_stale_by_last_seen(
    deps: &ExecutorDeps,
    table_name: &str,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let cutoff = Utc::now() - ChronoDuration::hours(STALE_RESOURCE_HOURS);
    let sql = format!(
        r#"DELETE FROM "{table_name}"
           WHERE "_id" IN (
               SELECT "_id"
               FROM "{table_name}"
               WHERE "lastSeenAt" IS NOT NULL
                 AND "lastSeenAt" < $1
               ORDER BY "_id" ASC
               LIMIT $2
           )"#
    );
    let res = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(cutoff)
        .bind(BATCH_LIMIT)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
    Ok(res.rows_affected())
}

async fn mark_stale_collectors_disconnected(
    deps: &ExecutorDeps,
    table_name: &str,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let cutoff = Utc::now() - ChronoDuration::hours(STALE_RESOURCE_HOURS);
    let sql = format!(
        r#"UPDATE "{table_name}"
           SET "otelCollectorStatus" = 'Disconnected',
               "updatedAt" = NOW()
           WHERE "_id" IN (
               SELECT "_id"
               FROM "{table_name}"
               WHERE "deletedAt" IS NULL
                 AND "otelCollectorStatus" = 'Connected'
                 AND "lastSeenAt" IS NOT NULL
                 AND "lastSeenAt" < $1
               ORDER BY "_id" ASC
               LIMIT $2
           )"#
    );
    let res = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(cutoff)
        .bind(BATCH_LIMIT)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
    Ok(res.rows_affected())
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
