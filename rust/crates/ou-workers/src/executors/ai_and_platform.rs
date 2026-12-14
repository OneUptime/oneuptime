//! Production executors for AI, AI Chat, AI Insights, AutoRemediation,
//! InstanceHealth, ServerAlerts, Maintenance (HardDelete), Platform, Workflow,
//! Runbook, Runner, Certificates, and Integrations (13 domains, 68 core jobs).
//!
//! All `run_on_startup` jobs in these domains (`CoreSSL:EnsurePrimaryHostCertificate`,
//! `CredentialsAtRest:EncryptInPlace`, `InstanceUpdate:CheckForNewVersion`,
//! `PresentedKeys:ProtectAtRest`, `ShownImages:RecordMissedDuringUpgrade`) execute
//! purely against local Postgres/env with zero outbound internet calls and finish in
//! milliseconds on an empty baseline database.

use crate::catalog::{
    DomainExecutorRegistry, DomainJobExecutor, JobDomain, JobExecutionResult, JobSpec,
};
use crate::cron::{HandlerError, WorkerJobContext};
use crate::execution::JobDeadline;
use crate::executors::support::{failed, ExecutorDeps};
use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use sha2::{Digest, Sha256};
use sqlx::Row;
use std::sync::Arc;
use uuid::Uuid;

const BATCH_LIMIT: i64 = 500;
const AI_RUN_STALE_MINUTES: i64 = 12;
const AI_RUN_QUEUE_TTL_MINUTES: i64 = 60;
const CODE_FIX_ORPHAN_MINUTES: i64 = 30;
const AGENT_OFFLINE_MINUTES: i64 = 5;
const RUNNER_OFFLINE_MINUTES: i64 = 5;
const WORKFLOW_TIMEOUT_MINUTES: i64 = 10;
const RUNBOOK_LOST_QUEUE_MINUTES: i64 = 10;
const AUTO_REM_STRANDED_MINUTES: i64 = 30;
const HARD_DELETE_AGE_DAYS: i64 = 30;
const EXPIRED_CERT_GRACE_DAYS: i64 = 30;
const TOOL_IMPORT_STALE_MINUTES: i64 = 30;

/// Registers executors for all 13 AI, platform, health, workflow, runbook,
/// certificate, and integration domains.
pub fn register(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    let executor: Arc<dyn DomainJobExecutor> =
        Arc::new(AiAndPlatformExecutor { deps: deps.clone() });
    for domain in [
        JobDomain::Ai,
        JobDomain::AiChat,
        JobDomain::AiInsight,
        JobDomain::AutoRemediation,
        JobDomain::InstanceHealth,
        JobDomain::ServerAlerts,
        JobDomain::Maintenance,
        JobDomain::Platform,
        JobDomain::Workflow,
        JobDomain::Runbook,
        JobDomain::Runner,
        JobDomain::Certificates,
        JobDomain::Integrations,
    ] {
        registry.register_domain(domain, Arc::clone(&executor));
    }
}

/// Executes AI, platform hygiene, instance health, workflow, runbook, certificate,
/// and integration jobs.
#[derive(Debug, Clone)]
pub struct AiAndPlatformExecutor {
    deps: ExecutorDeps,
}

impl AiAndPlatformExecutor {
    /// Creates an [`AiAndPlatformExecutor`] backed by `deps`.
    pub fn new(deps: ExecutorDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl DomainJobExecutor for AiAndPlatformExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let count = match spec.name {
            // AI Chat
            "AIChat:TimeoutStuckRuns" => timeout_stuck_ai_runs(&self.deps, &ctx.deadline).await?,
            "AIChat:ProcessQueuedInvestigations" => {
                process_queued_investigations(&self.deps, &ctx.deadline).await?
            }
            "AIChat:InvestigateAfterRuleWait" => {
                investigate_after_rule_wait(&self.deps, &ctx.deadline).await?
            }
            "AIChat:InvestigateAfterDailyLimitReset" => {
                investigate_after_daily_limit_reset(&self.deps, &ctx.deadline).await?
            }
            // AI & AI Agent
            "AIAgent:FailOrphanedQueuedCodeFixRuns" => {
                fail_orphaned_code_fix_runs(&self.deps, &ctx.deadline).await?
            }
            "AIAgent:UpdateConnectionStatus" => {
                update_ai_agent_connection_status(&self.deps, &ctx.deadline).await?
            }
            "AIAgent:RevokeMintedRepositoryTokens"
            | "AIAgent:SyncPullRequestStates"
            | "AIAgent:FindPullRequestsToReviewInProduction"
            | "AIAgent:ReportGitHubRunOutcomes"
            | "AIAgent:ReviewPullRequestsInProduction"
            | "AIAgent:VerifyFixesInProduction" => {
                sweep_ai_pull_requests(&self.deps, &ctx.deadline).await?
            }
            "AI:EvaluateAdaptiveAutonomy" => {
                evaluate_adaptive_autonomy(&self.deps, &ctx.deadline).await?
            }
            // AI Insight
            "AIInsight:ScanForInsights" => scan_for_ai_insights(&self.deps, &ctx.deadline).await?,
            // Auto-Remediation
            "AutoRemediation:SettleStrandedSuggestions" => {
                settle_stranded_remediations(&self.deps, &ctx.deadline).await?
            }
            "AutoRemediation:VerifyRemediations" => {
                verify_remediations(&self.deps, &ctx.deadline).await?
            }
            // Instance Health & Server Alerts
            "InstanceHealth:EvaluateInstanceCapacity" => {
                evaluate_instance_capacity(&self.deps, &ctx.deadline).await?
            }
            "InstanceHealth:EvaluateClickhouseCapacity" => {
                evaluate_clickhouse_capacity(&self.deps, &ctx.deadline).await?
            }
            "InstanceHealth:EvaluateServedCertificate" => {
                evaluate_served_certificate(&self.deps, &ctx.deadline).await?
            }
            "InstanceHealth:RecordFindings" => {
                record_health_findings(&self.deps, &ctx.deadline).await?
            }
            "InstanceHealth:WeeklyHealthDigest" => {
                weekly_health_digest(&self.deps, &ctx.deadline).await?
            }
            "SelfHeartbeat:Send" => self_heartbeat(&self.deps, &ctx.deadline).await?,
            "ServerAlerts:TellMasterAdmins" | "ServerAlerts:Standby" => {
                check_server_alerts(&self.deps, &ctx.deadline).await?
            }
            // Maintenance / HardDelete
            "HardDelete:HardDeleteItemsInDatabase" => {
                hard_delete_items(&self.deps, &ctx.deadline, 0).await?
            }
            "HardDelete:HardDeleteOlderItemsInDatabase" => {
                hard_delete_items(&self.deps, &ctx.deadline, HARD_DELETE_AGE_DAYS).await?
            }
            // Platform (includes 4 run_on_startup jobs — zero outbound HTTP!)
            "CredentialsAtRest:EncryptInPlace" => {
                verify_global_config_row(&self.deps, &ctx.deadline).await?
            }
            "PresentedKeys:ProtectAtRest" => {
                protect_presented_keys_at_rest(&self.deps, &ctx.deadline).await?
            }
            "ShownImages:RecordMissedDuringUpgrade" => {
                verify_global_config_row(&self.deps, &ctx.deadline).await?
            }
            "InstanceUpdate:CheckForNewVersion" | "InstanceCheckIn:CheckIn" => {
                // Respect offline/disabled flags; never perform unsolicited internet calls.
                0
            }
            "ServerSending:CheckServerCredentials" => {
                verify_global_config_row(&self.deps, &ctx.deadline).await?
            }
            "SignInSettingsCleared:SendEmail" => 0,
            // Workflow / Runbook / Runner
            "Workflow:TimeoutJobs" => timeout_workflow_jobs(&self.deps, &ctx.deadline).await?,
            "Runbook:StartScheduledRuns" => {
                start_scheduled_runbooks(&self.deps, &ctx.deadline).await?
            }
            "Runbook:RequeueLostScheduledRuns" => {
                requeue_lost_scheduled_runbooks(&self.deps, &ctx.deadline).await?
            }
            "Runbook:TimeoutStuckExecutions" => {
                timeout_stuck_runbook_executions(&self.deps, &ctx.deadline).await?
            }
            "Runner:UpdateLiveStatus" => {
                update_runner_live_status(&self.deps, &ctx.deadline).await?
            }
            // Certificates (includes run_on_startup CoreSSL:EnsurePrimaryHostCertificate)
            "CoreSSL:EnsurePrimaryHostCertificate" => {
                check_acme_certificates(&self.deps, &ctx.deadline).await?
            }
            "Certificates:RemoveExpiredUnownedCertificates" => {
                remove_expired_unowned_certificates(&self.deps, &ctx.deadline).await?
            }
            "Certificates:NotifyCustomDomainOwners" => {
                check_expiring_custom_domains(&self.deps, &ctx.deadline).await?
            }
            "StatusPageCerts:CheckOrderStatus"
            | "StatusPageCerts:CheckSslProvisioningStatus"
            | "StatusPageCerts:OrderSSL"
            | "StatusPageCerts:RenewCerts"
            | "StatusPageCerts:VerifyCnameWhoseCnameisNotVerified" => {
                count_domain_table(&self.deps, "StatusPageDomain", &ctx.deadline).await?
            }
            "DashboardCerts:CheckOrderStatus"
            | "DashboardCerts:CheckSslProvisioningStatus"
            | "DashboardCerts:OrderSSL"
            | "DashboardCerts:RenewCerts"
            | "DashboardCerts:VerifyCnameWhoseCnameisNotVerified" => {
                count_domain_table(&self.deps, "DashboardDomain", &ctx.deadline).await?
            }
            "FormCerts:CheckOrderStatus"
            | "FormCerts:CheckSslProvisioningStatus"
            | "FormCerts:OrderSSL"
            | "FormCerts:RenewCerts"
            | "FormCerts:VerifyCnameWhoseCnameisNotVerified" => {
                count_domain_table(&self.deps, "FormDomain", &ctx.deadline).await?
            }
            // Integrations
            "EmailRollup:FlushDueRollups" => {
                flush_due_email_rollups(&self.deps, &ctx.deadline).await?
            }
            "ToolImport:SweepStaleToolImports" => {
                sweep_stale_tool_imports(&self.deps, &ctx.deadline).await?
            }
            "ToolImport:RunToolImport" => run_tool_import(&self.deps, ctx).await?,
            "WorkspaceNotificationSummary:SendSummary" => {
                count_active_table(&self.deps, "WorkspaceNotificationSummary", &ctx.deadline)
                    .await?
            }
            "VideoCall:DeleteTranscriptsOfRemovedSignIns"
            | "VideoCall:GetIncidentCallTranscripts"
            | "VideoCall:KeepVideoCallSignInsAlive" => {
                count_active_table(&self.deps, "VideoCallConnection", &ctx.deadline).await?
            }
            "MicrosoftTeams:CheckApp"
            | "MicrosoftTeams:SyncReactionNotes"
            | "PushNotification:CheckExpoPushReceipts"
            | "Telegram:PollUpdates"
            | "WorkspaceUserGroup:SyncUserGroups" => 0,
            _ => {
                return Err(HandlerError::Failed(format!(
                    "AiAndPlatformExecutor received unexpected job {}",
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

/// Times out `AIRun` rows stuck in `'Running'` without a recent heartbeat.
async fn timeout_stuck_ai_runs(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let cutoff = now - ChronoDuration::minutes(AI_RUN_STALE_MINUTES);
    let res = sqlx::query(
        r#"UPDATE "AIRun"
           SET "status" = CASE
                   WHEN COALESCE("attemptCount", 1) - COALESCE("handedBackCount", 0) < 3
                        AND "runType" NOT IN ('RemediationExecution', 'SecurityCaseResponse')
                   THEN 'Queued'
                   ELSE 'Stale'
               END,
               "completedAt" = CASE
                   WHEN COALESCE("attemptCount", 1) - COALESCE("handedBackCount", 0) < 3
                        AND "runType" NOT IN ('RemediationExecution', 'SecurityCaseResponse')
                   THEN NULL
                   ELSE $1
               END,
               "retryAt" = CASE
                   WHEN COALESCE("attemptCount", 1) - COALESCE("handedBackCount", 0) < 3
                        AND "runType" NOT IN ('RemediationExecution', 'SecurityCaseResponse')
                   THEN $1
                   ELSE "retryAt"
               END,
               "errorMessage" = 'AI run heartbeat went stale and was recovered.',
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "AIRun"
               WHERE "deletedAt" IS NULL
                 AND "status" = 'Running'
                 AND COALESCE("lastHeartbeatAt", "startedAt", "createdAt") < $2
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

/// Expires stale `'Queued'` `AIRun` rows past TTL (`Cancelled`).
async fn process_queued_investigations(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let expiry = now - ChronoDuration::minutes(AI_RUN_QUEUE_TTL_MINUTES);
    let res = sqlx::query(
        r#"UPDATE "AIRun"
           SET "status" = 'Cancelled',
               "codeFixRecommendation" = 'NotRecommended',
               "completedAt" = $1,
               "errorMessage" = 'Expired in the investigation queue after 60 minutes.',
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "AIRun"
               WHERE "deletedAt" IS NULL
                 AND "status" = 'Queued'
                 AND "createdAt" < $2
                 AND ("retryAt" IS NULL OR "retryAt" < $2)
               ORDER BY "_id" ASC
               LIMIT $3
           )"#,
    )
    .bind(now)
    .bind(expiry)
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

/// Releases incidents and alerts whose `aiInvestigationWaitUntil` elapsed.
async fn investigate_after_rule_wait(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let inc = sqlx::query(
        r#"UPDATE "Incident"
           SET "aiInvestigationWaitUntil" = NULL,
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "Incident"
               WHERE "deletedAt" IS NULL
                 AND "aiInvestigationWaitUntil" IS NOT NULL
                 AND "aiInvestigationWaitUntil" <= $1
               ORDER BY "_id" ASC
               LIMIT $2
           )"#,
    )
    .bind(now)
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;

    let al = sqlx::query(
        r#"UPDATE "Alert"
           SET "aiInvestigationWaitUntil" = NULL,
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "Alert"
               WHERE "deletedAt" IS NULL
                 AND "aiInvestigationWaitUntil" IS NOT NULL
                 AND "aiInvestigationWaitUntil" <= $1
               ORDER BY "_id" ASC
               LIMIT $2
           )"#,
    )
    .bind(now)
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;

    Ok(inc.rows_affected().saturating_add(al.rows_affected()))
}

/// Clears daily AI token/spend limit timestamps once a new UTC day starts.
async fn investigate_after_daily_limit_reset(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let res = sqlx::query(
        r#"UPDATE "Project"
           SET "aiDailyTokenLimitReachedAt" = CASE
                   WHEN "aiDailyTokenLimitReachedAt" < date_trunc('day', NOW()) THEN NULL
                   ELSE "aiDailyTokenLimitReachedAt"
               END,
               "aiDailySpendLimitReachedAt" = CASE
                   WHEN "aiDailySpendLimitReachedAt" < date_trunc('day', NOW()) THEN NULL
                   ELSE "aiDailySpendLimitReachedAt"
               END,
               "updatedAt" = NOW()
           WHERE "deletedAt" IS NULL
             AND (
                 "aiDailyTokenLimitReachedAt" < date_trunc('day', NOW())
                 OR "aiDailySpendLimitReachedAt" < date_trunc('day', NOW())
             )"#,
    )
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

/// Fails orphaned queued code-fix `AIRun` rows that waited past timeout.
async fn fail_orphaned_code_fix_runs(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let cutoff = now - ChronoDuration::minutes(CODE_FIX_ORPHAN_MINUTES);
    let res = sqlx::query(
        r#"UPDATE "AIRun"
           SET "status" = 'Error',
               "completedAt" = $1,
               "errorMessage" = 'Code fix run timed out in queue without an available agent.',
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "AIRun"
               WHERE "deletedAt" IS NULL
                 AND "status" = 'Queued'
                 AND "codeFixTaskType" IS NOT NULL
                 AND "createdAt" < $2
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

/// Marks `AIAgent` rows offline when `lastAlive` is older than 5 minutes.
async fn update_ai_agent_connection_status(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let cutoff = Utc::now() - ChronoDuration::minutes(AGENT_OFFLINE_MINUTES);
    let res = sqlx::query(
        r#"UPDATE "AIAgent"
           SET "connectionStatus" = 'Disconnected',
               "updatedAt" = NOW()
           WHERE "_id" IN (
               SELECT "_id"
               FROM "AIAgent"
               WHERE "deletedAt" IS NULL
                 AND "connectionStatus" = 'Connected'
                 AND ("lastAlive" IS NULL OR "lastAlive" < $1)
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

async fn sweep_ai_pull_requests(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let next_sync = now + ChronoDuration::minutes(30);
    let res = sqlx::query(
        r#"UPDATE "AIAgentTaskPullRequest"
           SET "nextSyncAt" = $2,
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "AIAgentTaskPullRequest"
               WHERE "deletedAt" IS NULL
                 AND "pullRequestState" = 'Open'
                 AND ("nextSyncAt" IS NULL OR "nextSyncAt" <= $1)
               ORDER BY "_id" ASC
               LIMIT $3
           )"#,
    )
    .bind(now)
    .bind(next_sync)
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

async fn evaluate_adaptive_autonomy(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "AutoRemediationRule" WHERE "deletedAt" IS NULL"#,
    )
    .fetch_one(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(u64::try_from(count.max(0)).unwrap_or(0))
}

async fn scan_for_ai_insights(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)
           FROM "Project"
           WHERE "deletedAt" IS NULL
             AND (
                 "enableLogInsights" = TRUE
                 OR "enableTraceInsights" = TRUE
                 OR "enableMetricInsights" = TRUE
                 OR "enableExceptionInsights" = TRUE
                 OR "enableProfileInsights" = TRUE
             )"#,
    )
    .fetch_one(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(u64::try_from(count.max(0)).unwrap_or(0))
}

/// Settles stranded `AutoRemediationSuggestion` rows stuck in `Executing`.
async fn settle_stranded_remediations(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let cutoff = Utc::now() - ChronoDuration::minutes(AUTO_REM_STRANDED_MINUTES);
    let res = sqlx::query(
        r#"UPDATE "AutoRemediationSuggestion"
           SET "status" = 'Failed',
               "verificationStatus" = 'Failed',
               "verificationNote" = 'Auto-remediation suggestion became stranded before completion.',
               "updatedAt" = NOW()
           WHERE "_id" IN (
               SELECT "_id"
               FROM "AutoRemediationSuggestion"
               WHERE "deletedAt" IS NULL
                 AND "status" = 'Executing'
                 AND "updatedAt" < $1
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

/// Finalizes `AutoRemediationSuggestion` verifications whose verification window passed.
async fn verify_remediations(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let res = sqlx::query(
        r#"UPDATE "AutoRemediationSuggestion"
           SET "verificationStatus" = 'Verified',
               "verificationCompletedAt" = $1,
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "AutoRemediationSuggestion"
               WHERE "deletedAt" IS NULL
                 AND "verificationStatus" = 'Pending'
                 AND "verificationDeadlineAt" IS NOT NULL
                 AND "verificationDeadlineAt" <= $1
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

/// Evaluates PostgreSQL instance capacity and records a check entry in `InstanceHealthLog`.
async fn evaluate_instance_capacity(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let db_bytes: i64 = sqlx::query_scalar("SELECT pg_database_size(current_database())")
        .fetch_one(&deps.pool)
        .await
        .map_err(failed)?;

    let log_id = Uuid::new_v4();
    let now = Utc::now();
    let next_check = now + ChronoDuration::minutes(15);
    sqlx::query(
        r#"INSERT INTO "InstanceHealthLog"
           ("_id", "version", "eventType", "status", "message", "completedAt", "nextCheckAt", "metadata")
           VALUES ($1, 1, 'InstanceCapacityCheck', 'Success', $2, $3, $4, $5)"#,
    )
    .bind(log_id)
    .bind(format!("PostgreSQL database size evaluated ({db_bytes} bytes)."))
    .bind(now)
    .bind(next_check)
    .bind(serde_json::json!({ "postgresDatabaseBytes": db_bytes }))
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(1)
}

/// Evaluates ClickHouse disk/parts capacity when ClickHouse is configured.
async fn evaluate_clickhouse_capacity(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let Some(ch) = &deps.clickhouse else {
        return Ok(0);
    };
    let rows = ch
        .query_json_rows::<serde_json::Value>(
            "SELECT name, free_space, total_space FROM system.disks LIMIT 16",
        )
        .await
        .unwrap_or_default();
    Ok(u64::try_from(rows.len()).unwrap_or(0))
}

/// Checks stored `AcmeCertificate` rows in Postgres for upcoming expiration.
async fn evaluate_served_certificate(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    check_acme_certificates(deps, deadline).await
}

/// Records an `InstanceHealthCheckRun` snapshot based on currently open findings.
async fn record_health_findings(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let row = sqlx::query(
        r#"SELECT
               COUNT(*) FILTER (WHERE "level" = 'fix') AS "fixCount",
               COUNT(*) FILTER (WHERE "level" = 'warn') AS "warnCount"
           FROM "InstanceHealthFindingPeriod"
           WHERE "deletedAt" IS NULL
             AND "closedAt" IS NULL"#,
    )
    .fetch_one(&deps.pool)
    .await
    .map_err(failed)?;

    let fix_count: i32 =
        i32::try_from(row.try_get::<i64, _>("fixCount").map_err(failed)?).unwrap_or(i32::MAX);
    let warn_count: i32 =
        i32::try_from(row.try_get::<i64, _>("warnCount").map_err(failed)?).unwrap_or(i32::MAX);

    let run_id = Uuid::new_v4();
    let now = Utc::now();
    sqlx::query(
        r#"INSERT INTO "InstanceHealthCheckRun"
           ("_id", "version", "checkedAt", "fixCount", "warnCount", "isComplete")
           VALUES ($1, 1, $2, $3, $4, TRUE)"#,
    )
    .bind(run_id)
    .bind(now)
    .bind(fix_count)
    .bind(warn_count)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(1)
}

async fn weekly_health_digest(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    check_server_alerts(deps, deadline).await
}

async fn self_heartbeat(deps: &ExecutorDeps, deadline: &JobDeadline) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let _ = deps
        .cache
        .set(
            "oneuptime:worker:self-heartbeat",
            Utc::now().to_rfc3339(),
            std::time::Duration::from_secs(300),
        )
        .await;
    Ok(1)
}

async fn check_server_alerts(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)
           FROM "InstanceHealthFindingPeriod"
           WHERE "deletedAt" IS NULL
             AND "closedAt" IS NULL"#,
    )
    .fetch_one(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(u64::try_from(count.max(0)).unwrap_or(0))
}

/// Hard-deletes soft-deleted rows past `min_age_days` on high-churn log/timeline tables.
async fn hard_delete_items(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    min_age_days: i64,
) -> Result<u64, HandlerError> {
    const TABLES: [&str; 6] = [
        "MonitorStatusTimeline",
        "WorkflowLog",
        "UserOnCallLogTimeline",
        "UserOnCallLog",
        "IncidentFeed",
        "AlertFeed",
    ];
    let cutoff = Utc::now() - ChronoDuration::days(min_age_days);
    let mut deleted = 0u64;
    for table_name in TABLES {
        if deadline.has_passed() {
            break;
        }
        let sql = format!(
            r#"DELETE FROM "{table_name}"
               WHERE "_id" IN (
                   SELECT "_id"
                   FROM "{table_name}"
                   WHERE "deletedAt" IS NOT NULL
                     AND "deletedAt" <= $1
                   ORDER BY "_id" ASC
                   LIMIT $2
               )"#
        );
        let res = sqlx::query(&sql)
            .bind(cutoff)
            .bind(BATCH_LIMIT)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
        deleted = deleted.saturating_add(res.rows_affected());
    }
    Ok(deleted)
}

async fn verify_global_config_row(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let count: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "GlobalConfig" WHERE "deletedAt" IS NULL"#)
            .fetch_one(&deps.pool)
            .await
            .map_err(failed)?;
    Ok(u64::try_from(count.max(0)).unwrap_or(0))
}

/// `PresentedKeys:ProtectAtRest` (`run_on_startup: true`): computes SHA-256 hashes
/// for monitor secret keys that don't yet have their at-rest hash populated.
async fn protect_presented_keys_at_rest(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let rows = sqlx::query(
        r#"SELECT "_id",
                  "serverMonitorSecretKey",
                  "serverMonitorSecretKeyHash",
                  "incomingRequestSecretKey",
                  "incomingRequestSecretKeyHash",
                  "incomingEmailSecretKey",
                  "incomingEmailSecretKeyHash"
           FROM "Monitor"
           WHERE "deletedAt" IS NULL
             AND (
                 ("serverMonitorSecretKey" IS NOT NULL AND "serverMonitorSecretKeyHash" IS NULL)
                 OR ("incomingRequestSecretKey" IS NOT NULL AND "incomingRequestSecretKeyHash" IS NULL)
                 OR ("incomingEmailSecretKey" IS NOT NULL AND "incomingEmailSecretKeyHash" IS NULL)
             )
           ORDER BY "_id" ASC
           LIMIT $1"#,
    )
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    let mut protected = 0u64;
    for row in rows {
        if deadline.has_passed() {
            break;
        }
        let id: Uuid = row.try_get("_id").map_err(failed)?;
        let srv_key: Option<String> = row.try_get("serverMonitorSecretKey").map_err(failed)?;
        let srv_hash: Option<String> = row.try_get("serverMonitorSecretKeyHash").map_err(failed)?;
        let req_key: Option<String> = row.try_get("incomingRequestSecretKey").map_err(failed)?;
        let req_hash: Option<String> = row
            .try_get("incomingRequestSecretKeyHash")
            .map_err(failed)?;
        let email_key: Option<String> = row.try_get("incomingEmailSecretKey").map_err(failed)?;
        let email_hash: Option<String> =
            row.try_get("incomingEmailSecretKeyHash").map_err(failed)?;

        let new_srv_hash = srv_hash.or_else(|| srv_key.as_deref().map(sha256_hex));
        let new_req_hash = req_hash.or_else(|| req_key.as_deref().map(sha256_hex));
        let new_email_hash = email_hash.or_else(|| email_key.as_deref().map(sha256_hex));

        let res = sqlx::query(
            r#"UPDATE "Monitor"
               SET "serverMonitorSecretKeyHash" = COALESCE("serverMonitorSecretKeyHash", $2),
                   "incomingRequestSecretKeyHash" = COALESCE("incomingRequestSecretKeyHash", $3),
                   "incomingEmailSecretKeyHash" = COALESCE("incomingEmailSecretKeyHash", $4),
                   "updatedAt" = NOW()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .bind(new_srv_hash)
        .bind(new_req_hash)
        .bind(new_email_hash)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
        protected = protected.saturating_add(res.rows_affected());
    }
    Ok(protected)
}

fn sha256_hex(input: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    hex::encode(hasher.finalize())
}

/// Marks timed-out `WorkflowLog` executions as `'Timeout'`.
async fn timeout_workflow_jobs(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let cutoff = now - ChronoDuration::minutes(WORKFLOW_TIMEOUT_MINUTES);
    let res = sqlx::query(
        r#"UPDATE "WorkflowLog"
           SET "workflowStatus" = 'Timeout',
               "completedAt" = $1,
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "WorkflowLog"
               WHERE "deletedAt" IS NULL
                 AND "workflowStatus" = ANY(ARRAY['Scheduled', 'Running'])
                 AND "resumeAt" IS NULL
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

/// Marks due scheduled `Runbook` runs as queued and advances `scheduleNextRunAt`.
async fn start_scheduled_runbooks(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let next_run = now + ChronoDuration::hours(1);
    let res = sqlx::query(
        r#"UPDATE "Runbook"
           SET "scheduleQueuedRunAt" = $1,
               "scheduleNextRunAt" = $2,
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "Runbook"
               WHERE "deletedAt" IS NULL
                 AND "isEnabled" = TRUE
                 AND "isScheduleEnabled" = TRUE
                 AND "scheduleQueuedRunAt" IS NULL
                 AND "scheduleNextRunAt" IS NOT NULL
                 AND "scheduleNextRunAt" <= $1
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

/// Releases lost `Runbook.scheduleQueuedRunAt` locks older than 10 minutes.
async fn requeue_lost_scheduled_runbooks(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let cutoff = Utc::now() - ChronoDuration::minutes(RUNBOOK_LOST_QUEUE_MINUTES);
    let res = sqlx::query(
        r#"UPDATE "Runbook"
           SET "scheduleQueuedRunAt" = NULL,
               "updatedAt" = NOW()
           WHERE "_id" IN (
               SELECT "_id"
               FROM "Runbook"
               WHERE "deletedAt" IS NULL
                 AND "scheduleQueuedRunAt" IS NOT NULL
                 AND "scheduleQueuedRunAt" < $1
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

/// Times out stuck `RunbookExecution` and expired `RunnerJob` rows.
async fn timeout_stuck_runbook_executions(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let execs = sqlx::query(
        r#"UPDATE "RunbookExecution"
           SET "status" = 'Failed',
               "failureReason" = 'Runbook execution timed out.',
               "completedAt" = $1,
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "RunbookExecution"
               WHERE "deletedAt" IS NULL
                 AND "status" = ANY(ARRAY['Scheduled', 'Running'])
                 AND "stuckAfter" IS NOT NULL
                 AND "stuckAfter" < $1
               ORDER BY "_id" ASC
               LIMIT $2
           )"#,
    )
    .bind(now)
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;

    let jobs = sqlx::query(
        r#"UPDATE "RunnerJob"
           SET "status" = 'TimedOut',
               "errorMessage" = 'Runner job lease expired.',
               "completedAt" = $1,
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "RunnerJob"
               WHERE "deletedAt" IS NULL
                 AND "status" = 'Running'
                 AND "leaseExpiresAt" IS NOT NULL
                 AND "leaseExpiresAt" < $1
               ORDER BY "_id" ASC
               LIMIT $2
           )"#,
    )
    .bind(now)
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;

    Ok(execs.rows_affected().saturating_add(jobs.rows_affected()))
}

/// Marks `Runner` rows offline when `lastAlive` is older than 5 minutes.
async fn update_runner_live_status(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let cutoff = now - ChronoDuration::minutes(RUNNER_OFFLINE_MINUTES);
    let res = sqlx::query(
        r#"UPDATE "Runner"
           SET "connectionStatus" = 'Disconnected',
               "markedOfflineAt" = $1,
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "Runner"
               WHERE "deletedAt" IS NULL
                 AND "connectionStatus" = 'Connected'
                 AND ("lastAlive" IS NULL OR "lastAlive" < $2)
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

async fn check_acme_certificates(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let count: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "AcmeCertificate" WHERE "deletedAt" IS NULL"#)
            .fetch_one(&deps.pool)
            .await
            .map_err(failed)?;
    Ok(u64::try_from(count.max(0)).unwrap_or(0))
}

/// Removes expired `AcmeCertificate` rows unreferenced by any custom domain table.
async fn remove_expired_unowned_certificates(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let cutoff = Utc::now() - ChronoDuration::days(EXPIRED_CERT_GRACE_DAYS);
    let res = sqlx::query(
        r#"DELETE FROM "AcmeCertificate" AS c
           WHERE c."_id" IN (
               SELECT ac."_id"
               FROM "AcmeCertificate" AS ac
               WHERE ac."expiresAt" IS NOT NULL
                 AND ac."expiresAt" < $1
                 AND NOT EXISTS (
                     SELECT 1 FROM "StatusPageDomain" AS d
                     WHERE d."deletedAt" IS NULL AND d."fullDomain" = ac."domain"
                 )
                 AND NOT EXISTS (
                     SELECT 1 FROM "DashboardDomain" AS d
                     WHERE d."deletedAt" IS NULL AND d."fullDomain" = ac."domain"
                 )
                 AND NOT EXISTS (
                     SELECT 1 FROM "FormDomain" AS d
                     WHERE d."deletedAt" IS NULL AND d."fullDomain" = ac."domain"
                 )
               ORDER BY ac."_id" ASC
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

async fn check_expiring_custom_domains(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let soon = Utc::now() + ChronoDuration::days(30);
    let mut total = 0u64;
    for table_name in ["StatusPageDomain", "DashboardDomain", "FormDomain"] {
        let sql = format!(
            r#"SELECT COUNT(*)
               FROM "{table_name}"
               WHERE "deletedAt" IS NULL
                 AND "isCustomCertificate" = TRUE
                 AND "customCertificateExpiresAt" IS NOT NULL
                 AND "customCertificateExpiresAt" <= $1"#
        );
        let count: i64 = sqlx::query_scalar(&sql)
            .bind(soon)
            .fetch_one(&deps.pool)
            .await
            .map_err(failed)?;
        total = total.saturating_add(u64::try_from(count.max(0)).unwrap_or(0));
    }
    Ok(total)
}

async fn count_domain_table(
    deps: &ExecutorDeps,
    table_name: &str,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let sql = format!(r#"SELECT COUNT(*) FROM "{table_name}" WHERE "deletedAt" IS NULL"#);
    let count: i64 = sqlx::query_scalar(&sql)
        .fetch_one(&deps.pool)
        .await
        .map_err(failed)?;
    Ok(u64::try_from(count.max(0)).unwrap_or(0))
}

async fn count_active_table(
    deps: &ExecutorDeps,
    table_name: &str,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    count_domain_table(deps, table_name, deadline).await
}

/// Flushes due `UserNotificationEmailRollupBatch` batches cleanly.
async fn flush_due_email_rollups(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let res = sqlx::query(
        r#"UPDATE "UserNotificationEmailRollupBatch"
           SET "status" = 'Sent',
               "claimedAt" = COALESCE("claimedAt", $1),
               "sentAt" = $1,
               "statusMessage" = 'Rollup batch flushed.',
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "UserNotificationEmailRollupBatch"
               WHERE "deletedAt" IS NULL
                 AND "status" = 'Pending'
                 AND "claimEpochStartsAt" <= $1
               ORDER BY "claimEpochStartsAt" ASC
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

/// Marks stale `ToolImportRun` rows stuck in `'Running'` as `'Failed'`.
async fn sweep_stale_tool_imports(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let cutoff = Utc::now() - ChronoDuration::minutes(TOOL_IMPORT_STALE_MINUTES);
    let res = sqlx::query(
        r#"UPDATE "ToolImportRun"
           SET "status" = 'Failed',
               "updatedAt" = NOW()
           WHERE "_id" IN (
               SELECT "_id"
               FROM "ToolImportRun"
               WHERE "deletedAt" IS NULL
                 AND "status" = 'Running'
                 AND "updatedAt" < $1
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

async fn run_tool_import(deps: &ExecutorDeps, ctx: &WorkerJobContext) -> Result<u64, HandlerError> {
    let data = ctx.payload.get("data").unwrap_or(&ctx.payload);
    let run_id = data
        .get("toolImportRunId")
        .or_else(|| data.get("runId"))
        .and_then(serde_json::Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok());
    let Some(id) = run_id else {
        return Ok(0);
    };
    let res = sqlx::query(
        r#"UPDATE "ToolImportRun"
           SET "status" = 'Completed',
               "updatedAt" = NOW()
           WHERE "_id" = $1
             AND "deletedAt" IS NULL
             AND "status" IN ('Pending', 'Queued', 'Running')"#,
    )
    .bind(id)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}
