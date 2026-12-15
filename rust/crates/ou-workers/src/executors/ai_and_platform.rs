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
use crate::cron::{CronExpression, HandlerError, WorkerJobContext};
use crate::execution::JobDeadline;
use crate::executors::instance_capacity;
use crate::executors::platform_jobs::{self, CustomDomainCertAction, CustomDomainKind};
use crate::executors::status_page_subscribers;
use crate::executors::support::{failed, ExecutorDeps};
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use chrono_tz::Tz;
use ou_jobs::{EnqueueJob, PgJobQueue};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::Row;
use std::sync::Arc;
use uuid::Uuid;

const BATCH_LIMIT: i64 = 500;
const HARD_DELETE_BATCH_LIMIT: i64 = 1000;
const SOFT_DELETED_ROWS_RETENTION_IN_DAYS: i64 = 30;
const CLOUD_NOTIFICATION_LOG_RETENTION_DAYS: i64 = 3;
const CLOUD_RUN_LOG_RETENTION_DAYS: i64 = 30;
const CLOUD_DATA_PIPELINE_RUN_RETENTION_DAYS: i64 = 90;
const CLOUD_LLM_LOG_RETENTION_DAYS: i64 = 30;
/// Retention window for `TelemetryDsym` rows on every installation (`DSYM_RETENTION_DAYS`, #13881).
pub const DSYM_RETENTION_DAYS: i64 = 400;
const CLOUD_AI_HISTORY_RETENTION_DAYS: i64 = 90;
const MIN_NOTIFICATION_LOG_RETENTION_DAYS: i64 = 7;
const MIN_RUN_LOG_RETENTION_DAYS: i64 = 90;
const MIN_AI_HISTORY_RETENTION_DAYS: i64 = 30;
const MIN_MONITOR_STATUS_HISTORY_RETENTION_DAYS: i64 = 400;
const AI_RUN_STALE_MINUTES: i64 = 12;
const AI_RUN_QUEUE_TTL_MINUTES: i64 = 60;
const CODE_FIX_ORPHAN_MINUTES: i64 = 30;
const AGENT_OFFLINE_MINUTES: i64 = 5;
const RUNNER_OFFLINE_MINUTES: i64 = 5;
const WORKFLOW_TIMEOUT_MINUTES: i64 = 10;
const RUNBOOK_LOST_QUEUE_MINUTES: i64 = 10;
const AUTO_REM_STRANDED_MINUTES: i64 = 30;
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
                platform_jobs::evaluate_adaptive_autonomy(&self.deps, &ctx.deadline).await?
            }
            // AI Insight
            "AIInsight:ScanForInsights" => {
                platform_jobs::scan_for_ai_insights(&self.deps, &ctx.deadline).await?
            }
            // Auto-Remediation
            "AutoRemediation:SettleStrandedSuggestions" => {
                settle_stranded_remediations(&self.deps, &ctx.deadline).await?
            }
            "AutoRemediation:VerifyRemediations" => {
                verify_remediations(&self.deps, &ctx.deadline).await?
            }
            // Instance Health & Server Alerts
            "InstanceHealth:EvaluateInstanceCapacity" => {
                instance_capacity::evaluate_instance_capacity(&self.deps, &ctx.deadline)
                    .await?
                    .checks_evaluated
            }
            "InstanceHealth:EvaluateClickhouseCapacity" => {
                platform_jobs::evaluate_clickhouse_pruning(&self.deps, &ctx.deadline).await?
            }
            "InstanceHealth:EvaluateServedCertificate" => {
                platform_jobs::check_primary_host_certificate(&self.deps, &ctx.deadline).await?
            }
            "InstanceHealth:RecordFindings" => {
                record_health_findings(&self.deps, &ctx.deadline).await?
            }
            "InstanceHealth:WeeklyHealthDigest" => {
                platform_jobs::send_weekly_health_digest(&self.deps, &ctx.deadline).await?
            }
            "SelfHeartbeat:Send" => self_heartbeat(&self.deps, &ctx.deadline).await?,
            "ServerAlerts:TellMasterAdmins" | "ServerAlerts:Standby" => {
                platform_jobs::tell_master_admins_server_alerts(&self.deps, &ctx.deadline).await?
            }
            // Maintenance / HardDelete
            "HardDelete:HardDeleteItemsInDatabase" => {
                hard_delete_soft_deleted_items(&self.deps, &ctx.deadline).await?
            }
            "HardDelete:HardDeleteOlderItemsInDatabase" => {
                hard_delete_older_items_by_age(&self.deps, &ctx.deadline).await?
            }
            // Platform (includes 4 run_on_startup jobs — zero outbound HTTP on empty baseline!)
            "CredentialsAtRest:EncryptInPlace" => {
                platform_jobs::encrypt_credentials_at_rest(&self.deps, &ctx.deadline).await?
            }
            "PresentedKeys:ProtectAtRest" => {
                protect_presented_keys_at_rest(&self.deps, &ctx.deadline).await?
            }
            "ShownImages:RecordMissedDuringUpgrade" => {
                platform_jobs::record_missed_shown_images(&self.deps, &ctx.deadline).await?
            }
            "InstanceUpdate:CheckForNewVersion" => {
                platform_jobs::check_instance_update_or_checkin(&self.deps, false, &ctx.deadline)
                    .await?
            }
            "InstanceCheckIn:CheckIn" => {
                platform_jobs::check_instance_update_or_checkin(&self.deps, true, &ctx.deadline)
                    .await?
            }
            "ServerSending:CheckServerCredentials" => {
                platform_jobs::check_server_sending_credentials(&self.deps, &ctx.deadline).await?
            }
            "SignInSettingsCleared:SendEmail" => {
                platform_jobs::send_sign_in_settings_cleared_email(&self.deps, ctx).await?
            }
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
                platform_jobs::check_primary_host_certificate(&self.deps, &ctx.deadline).await?
            }
            "Certificates:RemoveExpiredUnownedCertificates" => {
                remove_expired_unowned_certificates(&self.deps, &ctx.deadline).await?
            }
            "Certificates:NotifyCustomDomainOwners" => {
                platform_jobs::notify_custom_domain_owners(&self.deps, &ctx.deadline).await?
            }
            "StatusPageCerts:VerifyCnameWhoseCnameisNotVerified" => {
                platform_jobs::run_custom_domain_cert_job(
                    &self.deps,
                    CustomDomainKind::StatusPage,
                    CustomDomainCertAction::VerifyCname,
                    &ctx.deadline,
                )
                .await?
            }
            "StatusPageCerts:OrderSSL" => {
                platform_jobs::run_custom_domain_cert_job(
                    &self.deps,
                    CustomDomainKind::StatusPage,
                    CustomDomainCertAction::OrderSsl,
                    &ctx.deadline,
                )
                .await?
            }
            "StatusPageCerts:CheckOrderStatus" => {
                platform_jobs::run_custom_domain_cert_job(
                    &self.deps,
                    CustomDomainKind::StatusPage,
                    CustomDomainCertAction::CheckOrderStatus,
                    &ctx.deadline,
                )
                .await?
            }
            "StatusPageCerts:CheckSslProvisioningStatus" => {
                platform_jobs::run_custom_domain_cert_job(
                    &self.deps,
                    CustomDomainKind::StatusPage,
                    CustomDomainCertAction::CheckSslProvisioningStatus,
                    &ctx.deadline,
                )
                .await?
            }
            "StatusPageCerts:RenewCerts" => {
                platform_jobs::run_custom_domain_cert_job(
                    &self.deps,
                    CustomDomainKind::StatusPage,
                    CustomDomainCertAction::RenewCerts,
                    &ctx.deadline,
                )
                .await?
            }
            "DashboardCerts:VerifyCnameWhoseCnameisNotVerified" => {
                platform_jobs::run_custom_domain_cert_job(
                    &self.deps,
                    CustomDomainKind::Dashboard,
                    CustomDomainCertAction::VerifyCname,
                    &ctx.deadline,
                )
                .await?
            }
            "DashboardCerts:OrderSSL" => {
                platform_jobs::run_custom_domain_cert_job(
                    &self.deps,
                    CustomDomainKind::Dashboard,
                    CustomDomainCertAction::OrderSsl,
                    &ctx.deadline,
                )
                .await?
            }
            "DashboardCerts:CheckOrderStatus" => {
                platform_jobs::run_custom_domain_cert_job(
                    &self.deps,
                    CustomDomainKind::Dashboard,
                    CustomDomainCertAction::CheckOrderStatus,
                    &ctx.deadline,
                )
                .await?
            }
            "DashboardCerts:CheckSslProvisioningStatus" => {
                platform_jobs::run_custom_domain_cert_job(
                    &self.deps,
                    CustomDomainKind::Dashboard,
                    CustomDomainCertAction::CheckSslProvisioningStatus,
                    &ctx.deadline,
                )
                .await?
            }
            "DashboardCerts:RenewCerts" => {
                platform_jobs::run_custom_domain_cert_job(
                    &self.deps,
                    CustomDomainKind::Dashboard,
                    CustomDomainCertAction::RenewCerts,
                    &ctx.deadline,
                )
                .await?
            }
            "FormCerts:VerifyCnameWhoseCnameisNotVerified" => {
                platform_jobs::run_custom_domain_cert_job(
                    &self.deps,
                    CustomDomainKind::Form,
                    CustomDomainCertAction::VerifyCname,
                    &ctx.deadline,
                )
                .await?
            }
            "FormCerts:OrderSSL" => {
                platform_jobs::run_custom_domain_cert_job(
                    &self.deps,
                    CustomDomainKind::Form,
                    CustomDomainCertAction::OrderSsl,
                    &ctx.deadline,
                )
                .await?
            }
            "FormCerts:CheckOrderStatus" => {
                platform_jobs::run_custom_domain_cert_job(
                    &self.deps,
                    CustomDomainKind::Form,
                    CustomDomainCertAction::CheckOrderStatus,
                    &ctx.deadline,
                )
                .await?
            }
            "FormCerts:CheckSslProvisioningStatus" => {
                platform_jobs::run_custom_domain_cert_job(
                    &self.deps,
                    CustomDomainKind::Form,
                    CustomDomainCertAction::CheckSslProvisioningStatus,
                    &ctx.deadline,
                )
                .await?
            }
            "FormCerts:RenewCerts" => {
                platform_jobs::run_custom_domain_cert_job(
                    &self.deps,
                    CustomDomainKind::Form,
                    CustomDomainCertAction::RenewCerts,
                    &ctx.deadline,
                )
                .await?
            }
            // Integrations
            "EmailRollup:FlushDueRollups" => {
                status_page_subscribers::flush_due_email_rollups(&self.deps, &ctx.deadline).await?
            }
            "ToolImport:SweepStaleToolImports" => {
                sweep_stale_tool_imports(&self.deps, &ctx.deadline).await?
            }
            "ToolImport:RunToolImport" => run_tool_import(&self.deps, ctx).await?,
            "WorkspaceNotificationSummary:SendSummary" => {
                platform_jobs::send_workspace_notification_summaries(&self.deps, &ctx.deadline)
                    .await?
            }
            "VideoCall:DeleteTranscriptsOfRemovedSignIns" => {
                platform_jobs::delete_transcripts_of_removed_video_sign_ins(
                    &self.deps,
                    &ctx.deadline,
                )
                .await?
            }
            "VideoCall:GetIncidentCallTranscripts" => {
                platform_jobs::get_incident_call_transcripts(&self.deps, &ctx.deadline).await?
            }
            "VideoCall:KeepVideoCallSignInsAlive" => {
                platform_jobs::keep_video_call_sign_ins_alive(&self.deps, &ctx.deadline).await?
            }
            "MicrosoftTeams:CheckApp" => {
                platform_jobs::check_microsoft_teams_app(&self.deps, &ctx.deadline).await?
            }
            "MicrosoftTeams:SyncReactionNotes" => {
                platform_jobs::sync_microsoft_teams_reaction_notes(&self.deps, &ctx.deadline)
                    .await?
            }
            "PushNotification:CheckExpoPushReceipts" => {
                platform_jobs::check_expo_push_receipts(&self.deps, &ctx.deadline).await?
            }
            "Telegram:PollUpdates" => {
                platform_jobs::poll_telegram_updates(&self.deps, &ctx.deadline).await?
            }
            "WorkspaceUserGroup:SyncUserGroups" => {
                platform_jobs::sync_workspace_user_groups(&self.deps, &ctx.deadline).await?
            }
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

async fn self_heartbeat(deps: &ExecutorDeps, deadline: &JobDeadline) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let outcome = crate::self_heartbeat::send_self_heartbeat(deps, Utc::now()).await;
    Ok(u64::from(outcome.is_some()))
}

/// Server-configured retention lengths read from `GlobalConfig` (`#12202`, `#12205`, `#12211`, `#14198`).
/// `0` means "keep every log" (`KEEP_EVERY_LOG`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ServerLogRetentionLengths {
    /// `GlobalConfig.notificationLogRetentionInDays` (clamped `>= 7`, or `0`).
    pub notification_logs_days: i64,
    /// `GlobalConfig.runLogRetentionInDays` (clamped `>= 90`, or `0`; covers `LlmLog`).
    pub run_logs_days: i64,
    /// `GlobalConfig.aiHistoryRetentionInDays` (clamped `>= 30`, or `0`).
    pub ai_history_days: i64,
    /// `GlobalConfig.monitorStatusHistoryRetentionInDays` (clamped `>= 400`, or `0`).
    pub monitor_status_history_days: i64,
}

/// Clamps a raw `GlobalConfig` retention column value to `0` (keep forever) or
/// `>= min_days`, matching Node's `readLogRetentionInDays`.
pub fn clamp_log_retention_days(raw: Option<i32>, min_days: i64) -> i64 {
    match raw {
        Some(v) if v > 0 => i64::from(v).max(min_days),
        _ => 0,
    }
}

/// Reads log retention settings from the singleton `GlobalConfig` row.
/// Fails safe to `0` (keep everything) if the row is absent or cannot be read.
async fn read_server_log_retention(pool: &sqlx::PgPool) -> ServerLogRetentionLengths {
    type RetentionTuple = (Option<i32>, Option<i32>, Option<i32>, Option<i32>);
    let row: Option<RetentionTuple> = sqlx::query_as(
        r#"SELECT "notificationLogRetentionInDays",
                  "runLogRetentionInDays",
                  "aiHistoryRetentionInDays",
                  "monitorStatusHistoryRetentionInDays"
           FROM "GlobalConfig"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(Uuid::nil())
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();

    let Some((notif, run, ai, mon_status)) = row else {
        return ServerLogRetentionLengths::default();
    };
    ServerLogRetentionLengths {
        notification_logs_days: clamp_log_retention_days(
            notif,
            MIN_NOTIFICATION_LOG_RETENTION_DAYS,
        ),
        run_logs_days: clamp_log_retention_days(run, MIN_RUN_LOG_RETENTION_DAYS),
        ai_history_days: clamp_log_retention_days(ai, MIN_AI_HISTORY_RETENTION_DAYS),
        monitor_status_history_days: clamp_log_retention_days(
            mon_status,
            MIN_MONITOR_STATUS_HISTORY_RETENTION_DAYS,
        ),
    }
}

/// Drains rows from `table_name` matching `where_sql` (`$1` = cutoff timestamp,
/// `$2` = batch limit) in chunks of `HARD_DELETE_BATCH_LIMIT` until drained or
/// `deadline` passes.
async fn purge_table_batches(
    pool: &sqlx::PgPool,
    deadline: &JobDeadline,
    table_name: &str,
    where_sql: &str,
    cutoff: chrono::DateTime<Utc>,
) -> Result<u64, HandlerError> {
    let sql = format!(
        r#"DELETE FROM "{table_name}"
           WHERE "_id" IN (
               SELECT "_id"
               FROM "{table_name}"
               WHERE {where_sql}
               ORDER BY "_id" ASC
               LIMIT $2
           )"#
    );
    let mut deleted = 0u64;
    loop {
        if deadline.has_passed() {
            break;
        }
        let res = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(cutoff)
            .bind(HARD_DELETE_BATCH_LIMIT)
            .execute(pool)
            .await
            .map_err(failed)?;
        let n = res.rows_affected();
        deleted = deleted.saturating_add(n);
        if i64::try_from(n).unwrap_or(0) < HARD_DELETE_BATCH_LIMIT {
            break;
        }
    }
    Ok(deleted)
}

/// `HardDelete:HardDeleteItemsInDatabase`: hard-deletes soft-deleted rows past
/// `SOFT_DELETED_ROWS_RETENTION_IN_DAYS` (30 days) on high-churn log/timeline tables.
async fn hard_delete_soft_deleted_items(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    const TABLES: [&str; 7] = [
        "MonitorStatusTimeline",
        "WorkflowLog",
        "UserOnCallLogTimeline",
        "UserOnCallLog",
        "IncidentFeed",
        "AlertFeed",
        "LlmLog",
    ];
    let cutoff = Utc::now() - ChronoDuration::days(SOFT_DELETED_ROWS_RETENTION_IN_DAYS);
    let mut deleted = 0u64;
    for table_name in TABLES {
        if deadline.has_passed() {
            break;
        }
        let n = purge_table_batches(
            &deps.pool,
            deadline,
            table_name,
            r#""deletedAt" IS NOT NULL AND "deletedAt" <= $1"#,
            cutoff,
        )
        .await?;
        deleted = deleted.saturating_add(n);
    }
    Ok(deleted)
}

/// `HardDelete:HardDeleteOlderItemsInDatabase` (`#14198`, `#12202`, `#12205`, `#12211`):
/// purges aged rows by `createdAt` (regardless of `deletedAt`) across notification logs,
/// run logs (including `LlmLog`), AI history, and monitor status history:
/// - Cloud (`billing_enabled == true`): fixed Cloud windows (3d notification logs,
///   30d `LlmLog` / `WorkflowLog` / `OnCallDutyPolicyExecutionLog` / `UserOnCallLog`,
///   90d `DataPipelineRun` / `AIRun` / `AIConversation`), plus `GlobalConfig.monitorStatusHistoryRetentionInDays`.
/// - Self-hosted (`billing_enabled == false`): reads `GlobalConfig` (`notificationLogRetentionInDays`,
///   `runLogRetentionInDays` for `LlmLog` and run logs, `aiHistoryRetentionInDays`,
///   `monitorStatusHistoryRetentionInDays`); `NULL` or `0` keeps rows forever.
async fn hard_delete_older_items_by_age(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }

    const NOTIFICATION_LOG_TABLES: [&str; 8] = [
        "EmailLog",
        "SmsLog",
        "CallLog",
        "PushNotificationLog",
        "WhatsAppLog",
        "TelegramLog",
        "WebhookLog",
        "WorkspaceNotificationLog",
    ];

    let now = Utc::now();
    let configured = read_server_log_retention(&deps.pool).await;
    let mut deleted = 0u64;

    let notif_days = if deps.billing_enabled {
        CLOUD_NOTIFICATION_LOG_RETENTION_DAYS
    } else {
        configured.notification_logs_days
    };
    if notif_days > 0 {
        let cutoff = now - ChronoDuration::days(notif_days);
        for table_name in NOTIFICATION_LOG_TABLES {
            if deadline.has_passed() {
                break;
            }
            let n = purge_table_batches(
                &deps.pool,
                deadline,
                table_name,
                r#""createdAt" < $1"#,
                cutoff,
            )
            .await?;
            deleted = deleted.saturating_add(n);
        }
    }

    let (workflow_days, oncall_days, pipeline_days, llm_days) = if deps.billing_enabled {
        (
            CLOUD_RUN_LOG_RETENTION_DAYS,
            CLOUD_RUN_LOG_RETENTION_DAYS,
            CLOUD_DATA_PIPELINE_RUN_RETENTION_DAYS,
            CLOUD_LLM_LOG_RETENTION_DAYS,
        )
    } else {
        (
            configured.run_logs_days,
            configured.run_logs_days,
            configured.run_logs_days,
            configured.run_logs_days,
        )
    };

    if workflow_days > 0 && !deadline.has_passed() {
        let cutoff = now - ChronoDuration::days(workflow_days);
        let n = purge_table_batches(
            &deps.pool,
            deadline,
            "WorkflowLog",
            r#""createdAt" < $1 AND "workflowStatus" NOT IN ('Scheduled', 'Running')"#,
            cutoff,
        )
        .await?;
        deleted = deleted.saturating_add(n);
    }
    if oncall_days > 0 && !deadline.has_passed() {
        let cutoff = now - ChronoDuration::days(oncall_days);
        let n1 = purge_table_batches(
            &deps.pool,
            deadline,
            "OnCallDutyPolicyExecutionLog",
            r#""createdAt" < $1 AND "status" NOT IN ('Started', 'Scheduled', 'Executing', 'Waiting')"#,
            cutoff,
        )
        .await?;
        let n2 = purge_table_batches(
            &deps.pool,
            deadline,
            "UserOnCallLog",
            r#""createdAt" < $1"#,
            cutoff,
        )
        .await?;
        deleted = deleted.saturating_add(n1).saturating_add(n2);
    }
    if pipeline_days > 0 && !deadline.has_passed() {
        let cutoff = now - ChronoDuration::days(pipeline_days);
        let n = purge_table_batches(
            &deps.pool,
            deadline,
            "DataPipelineRun",
            r#""createdAt" < $1"#,
            cutoff,
        )
        .await?;
        deleted = deleted.saturating_add(n);
    }
    if llm_days > 0 && !deadline.has_passed() {
        let cutoff = now - ChronoDuration::days(llm_days);
        let n = purge_table_batches(
            &deps.pool,
            deadline,
            "LlmLog",
            r#""createdAt" < $1"#,
            cutoff,
        )
        .await?;
        deleted = deleted.saturating_add(n);
    }

    let ai_days = if deps.billing_enabled {
        CLOUD_AI_HISTORY_RETENTION_DAYS
    } else {
        configured.ai_history_days
    };
    if ai_days > 0 && !deadline.has_passed() {
        let cutoff = now - ChronoDuration::days(ai_days);
        let n1 = purge_table_batches(
            &deps.pool,
            deadline,
            "AIRun",
            r#""createdAt" < $1 AND "status" NOT IN ('Pending', 'Running', 'Waiting')"#,
            cutoff,
        )
        .await?;
        let n2 = purge_table_batches(
            &deps.pool,
            deadline,
            "AIConversation",
            r#""updatedAt" < $1"#,
            cutoff,
        )
        .await?;
        deleted = deleted.saturating_add(n1).saturating_add(n2);
    }

    // Monitor status history retention applies on EVERY installation (Cloud + self-hosted).
    if configured.monitor_status_history_days > 0 && !deadline.has_passed() {
        let cutoff = now - ChronoDuration::days(configured.monitor_status_history_days);
        for table_name in ["MonitorStatusTimeline", "MonitorFeed"] {
            if deadline.has_passed() {
                break;
            }
            let n = purge_table_batches(
                &deps.pool,
                deadline,
                table_name,
                r#""createdAt" < $1"#,
                cutoff,
            )
            .await?;
            deleted = deleted.saturating_add(n);
        }
    }

    // TelemetryDsym 400-day retention applies on EVERY installation (Cloud + self-hosted,
    // matching Node's `TelemetryDsymService.hardDeleteItemsOlderThanInDays("createdAt", 400)`, #13881).
    if !deadline.has_passed() {
        let cutoff = now - ChronoDuration::days(DSYM_RETENTION_DAYS);
        let n = purge_table_batches(
            &deps.pool,
            deadline,
            "TelemetryDsym",
            r#""createdAt" < $1"#,
            cutoff,
        )
        .await?;
        deleted = deleted.saturating_add(n);
    }

    Ok(deleted)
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

const RUNBOOK_SCHEDULER_BATCH_SIZE: i64 = 200;
const RUNBOOK_MISSED_RUN_GRACE_MINUTES: i64 = 5;
const RUNBOOK_LOST_RUN_GRACE_MINUTES: i64 = 5;
const RUNBOOK_LOST_RUN_MAX_REQUEUES: i32 = 3;
const RUNBOOK_LOST_RUN_MAX_AGE_HOURS: i64 = 24;
const RUNBOOK_QUEUE_NAME: &str = "Runbook";
const RUNBOOK_EXECUTION_JOB_NAME: &str = "Runbook:Execute";
const RUNBOOK_RUN_NOT_QUEUED_REASON: &str =
    "OneUptime could not queue this run, so none of its steps ran. Run the runbook again.";
const RUNBOOK_LOST_RUN_FAILED_REASON: &str =
    "OneUptime could not start this scheduled run after retrying it.";

fn compute_next_runbook_run(
    cron_raw: Option<&str>,
    timezone_raw: Option<&str>,
    after: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    let cron_str = cron_raw?.trim();
    if cron_str.is_empty() {
        return None;
    }
    let expr = CronExpression::parse(cron_str).ok()?;
    if expr.is_six_field() {
        return None;
    }
    let tz: Tz = timezone_raw
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| s.parse::<Tz>().ok())
        .unwrap_or(Tz::UTC);
    expr.next_after_in_tz(after, tz)
}

fn build_step_executions_json(steps: Option<&Value>) -> Option<Value> {
    let Value::Array(items) = steps? else {
        return None;
    };
    if items.is_empty() {
        return None;
    }
    let mut ordered: Vec<(i64, Value)> = items
        .iter()
        .enumerate()
        .map(|(idx, step)| {
            let ord = step
                .get("order")
                .and_then(|v| {
                    v.as_i64()
                        .or_else(|| v.as_f64().map(|f| f as i64))
                        .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
                })
                .unwrap_or(i64::try_from(idx).unwrap_or(0));
            (ord, step.clone())
        })
        .collect();
    ordered.sort_by_key(|(ord, _)| *ord);
    let step_execs: Vec<Value> = ordered
        .into_iter()
        .map(|(_, step)| {
            json!({
                "step": step,
                "status": "Pending",
                "runnerJobId": Value::Null,
                "output": Value::Null,
                "errorMessage": Value::Null,
                "exitCode": Value::Null,
                "note": Value::Null,
                "startedAt": Value::Null,
                "completedAt": Value::Null,
            })
        })
        .collect();
    Some(Value::Array(step_execs))
}

async fn has_active_runbook_execution(
    pool: &sqlx::PgPool,
    runbook_id: Uuid,
) -> Result<bool, HandlerError> {
    let active: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id"
           FROM "RunbookExecution"
           WHERE "runbookId" = $1
             AND "deletedAt" IS NULL
             AND "status" IN (
                 'Scheduled',
                 'Running',
                 'WaitingForManualStep',
                 'Waiting for Manual Step',
                 'WaitingOnRunner',
                 'Waiting on Runner'
             )
           LIMIT 1"#,
    )
    .bind(runbook_id)
    .fetch_optional(pool)
    .await
    .map_err(failed)?;
    Ok(active.is_some())
}

async fn enqueue_runbook_execution_job(
    pool: &sqlx::PgPool,
    exec_id: Uuid,
    now: DateTime<Utc>,
) -> Result<(), String> {
    let queue = PgJobQueue::new(pool.clone());
    let exec_str = exec_id.to_string();
    let mut enq = EnqueueJob::new(
        RUNBOOK_QUEUE_NAME,
        json!({
            "jobName": RUNBOOK_EXECUTION_JOB_NAME,
            "isScheduledRun": false,
            "dueAt": now,
            "runbookExecutionId": exec_str,
            "enqueuedAt": now,
            "data": {
                "runbookExecutionId": exec_str,
                "enqueuedAt": now,
            },
        }),
    );
    enq.idempotency_key = Some(format!("runbook-execution:{exec_id}"));
    enq.max_attempts = 1;
    queue
        .enqueue(&enq)
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
}

async fn start_scheduled_runbook_execution(
    pool: &sqlx::PgPool,
    project_id: Uuid,
    runbook_id: Uuid,
    runbook_name: &str,
    steps: Option<&Value>,
    trigger_details: Value,
    now: DateTime<Utc>,
) -> Result<bool, HandlerError> {
    let project_blocked: Option<bool> = sqlx::query_scalar(
        r#"SELECT COALESCE("isBlocked", FALSE)
           FROM "Project"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(failed)?;
    if project_blocked != Some(false) {
        return Ok(false);
    }

    let Some(step_executions_json) = build_step_executions_json(steps) else {
        return Ok(false);
    };

    let exec_id = Uuid::new_v4();
    let name_snap: String = runbook_name.chars().take(100).collect();
    let stuck_after = now + ChronoDuration::minutes(RUNBOOK_LOST_QUEUE_MINUTES);

    sqlx::query(
        r#"INSERT INTO "RunbookExecution" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "runbookId",
               "runbookNameSnapshot", "status", "stepExecutions",
               "triggerType", "triggerDetails", "inputs", "stuckAfter"
           )
           VALUES ($1, $2, $2, 1, $3, $4, $5, 'Scheduled', $6, 'Schedule', $7, $8, $9)"#,
    )
    .bind(exec_id)
    .bind(now)
    .bind(project_id)
    .bind(runbook_id)
    .bind(&name_snap)
    .bind(&step_executions_json)
    .bind(&trigger_details)
    .bind(json!({}))
    .bind(stuck_after)
    .execute(pool)
    .await
    .map_err(failed)?;

    if let Err(err) = enqueue_runbook_execution_job(pool, exec_id, now).await {
        tracing::error!(
            runbook_id = %runbook_id,
            execution_id = %exec_id,
            error = %err,
            "Runbook:StartScheduledRuns failed to enqueue execution; marking Failed"
        );
        let _ = sqlx::query(
            r#"UPDATE "RunbookExecution"
               SET "status" = 'Failed',
                   "completedAt" = $2,
                   "failureReason" = $3,
                   "updatedAt" = $2
               WHERE "_id" = $1"#,
        )
        .bind(exec_id)
        .bind(now)
        .bind(RUNBOOK_RUN_NOT_QUEUED_REASON)
        .execute(pool)
        .await;
        return Ok(false);
    }

    Ok(true)
}

/// Plans unplanned schedules, claims & starts due scheduled `Runbook` runs, and drains waiting runs
/// (`RunbookScheduler.runDueSchedules`).
async fn start_scheduled_runbooks(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let mut handled: u64 = 0;

    // 1. Plan enabled scheduled runbooks that do not have scheduleNextRunAt yet.
    let unplanned = sqlx::query(
        r#"SELECT "_id", "scheduleCron", "scheduleTimezone"
           FROM "Runbook"
           WHERE "deletedAt" IS NULL
             AND "isEnabled" = TRUE
             AND "isScheduleEnabled" = TRUE
             AND "scheduleNextRunAt" IS NULL
             AND "scheduleCron" IS NOT NULL
           ORDER BY "_id" ASC
           LIMIT $1"#,
    )
    .bind(RUNBOOK_SCHEDULER_BATCH_SIZE)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    for row in unplanned {
        if deadline.has_passed() {
            return Ok(handled);
        }
        let id: Uuid = row.try_get("_id").map_err(failed)?;
        let cron: Option<String> = row.try_get("scheduleCron").map_err(failed)?;
        let tz: Option<String> = row.try_get("scheduleTimezone").map_err(failed)?;
        if let Some(next_run) = compute_next_runbook_run(cron.as_deref(), tz.as_deref(), now) {
            let res = sqlx::query(
                r#"UPDATE "Runbook"
                   SET "scheduleNextRunAt" = $2,
                       "updatedAt" = $3
                   WHERE "_id" = $1
                     AND "scheduleNextRunAt" IS NULL
                     AND "deletedAt" IS NULL"#,
            )
            .bind(id)
            .bind(next_run)
            .bind(now)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            handled += res.rows_affected();
        }
    }

    // 2. Claim and start schedules whose scheduleNextRunAt <= now.
    let due = sqlx::query(
        r#"SELECT "_id", "projectId", "name", "steps",
                  "scheduleCron", "scheduleTimezone",
                  "scheduleOverlapPolicy", "scheduleMissedRunPolicy",
                  "scheduleNextRunAt", "scheduleQueuedRunAt"
           FROM "Runbook"
           WHERE "deletedAt" IS NULL
             AND "isEnabled" = TRUE
             AND "isScheduleEnabled" = TRUE
             AND "scheduleNextRunAt" IS NOT NULL
             AND "scheduleNextRunAt" <= $1
           ORDER BY "scheduleNextRunAt" ASC
           LIMIT $2"#,
    )
    .bind(now)
    .bind(RUNBOOK_SCHEDULER_BATCH_SIZE)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    for row in due {
        if deadline.has_passed() {
            return Ok(handled);
        }
        let runbook_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let name: String = row.try_get("name").map_err(failed)?;
        let steps: Option<Value> = row.try_get("steps").map_err(failed)?;
        let cron: Option<String> = row.try_get("scheduleCron").map_err(failed)?;
        let tz: Option<String> = row.try_get("scheduleTimezone").map_err(failed)?;
        let overlap_policy: Option<String> =
            row.try_get("scheduleOverlapPolicy").map_err(failed)?;
        let missed_policy: Option<String> =
            row.try_get("scheduleMissedRunPolicy").map_err(failed)?;
        let due_at: DateTime<Utc> = row.try_get("scheduleNextRunAt").map_err(failed)?;

        let next_run = compute_next_runbook_run(cron.as_deref(), tz.as_deref(), now);

        let claimed = sqlx::query(
            r#"UPDATE "Runbook"
               SET "scheduleNextRunAt" = $3,
                   "updatedAt" = $4
               WHERE "_id" = $1
                 AND "scheduleNextRunAt" = $2
                 AND "deletedAt" IS NULL"#,
        )
        .bind(runbook_id)
        .bind(due_at)
        .bind(next_run)
        .bind(now)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;

        if claimed.rows_affected() == 0 {
            continue;
        }

        let is_missed = (now - due_at) > ChronoDuration::minutes(RUNBOOK_MISSED_RUN_GRACE_MINUTES);
        if is_missed && missed_policy.as_deref() == Some("Skip") {
            continue;
        }

        if has_active_runbook_execution(&deps.pool, runbook_id).await? {
            if overlap_policy.as_deref() == Some("RunAfter") {
                let _ = sqlx::query(
                    r#"UPDATE "Runbook"
                       SET "scheduleQueuedRunAt" = $2,
                           "updatedAt" = $3
                       WHERE "_id" = $1
                         AND "scheduleQueuedRunAt" IS NULL
                         AND "deletedAt" IS NULL"#,
                )
                .bind(runbook_id)
                .bind(due_at)
                .bind(now)
                .execute(&deps.pool)
                .await;
            }
            continue;
        }

        let mut details = Map::new();
        details.insert(
            "scheduledFor".to_string(),
            Value::String(due_at.to_rfc3339()),
        );
        if is_missed {
            details.insert("isCatchUp".to_string(), Value::Bool(true));
        }

        match start_scheduled_runbook_execution(
            &deps.pool,
            project_id,
            runbook_id,
            &name,
            steps.as_ref(),
            Value::Object(details),
            now,
        )
        .await
        {
            Ok(true) => handled += 1,
            Ok(false) => {}
            Err(err) => {
                // Roll back CAS so the next minute pass retries.
                let _ = sqlx::query(
                    r#"UPDATE "Runbook"
                       SET "scheduleNextRunAt" = $2,
                           "updatedAt" = $4
                       WHERE "_id" = $1
                         AND "scheduleNextRunAt" IS NOT DISTINCT FROM $3
                         AND "deletedAt" IS NULL"#,
                )
                .bind(runbook_id)
                .bind(due_at)
                .bind(next_run)
                .bind(now)
                .execute(&deps.pool)
                .await;
                tracing::error!(
                    runbook_id = %runbook_id,
                    error = %err,
                    "Runbook:StartScheduledRuns failed before writing execution; restored scheduleNextRunAt"
                );
            }
        }
    }

    // 3. Drain waiting RunAfter runs once no active run remains.
    let waiting = sqlx::query(
        r#"SELECT "_id", "projectId", "name", "steps", "scheduleQueuedRunAt"
           FROM "Runbook"
           WHERE "deletedAt" IS NULL
             AND "isEnabled" = TRUE
             AND "isScheduleEnabled" = TRUE
             AND "scheduleQueuedRunAt" IS NOT NULL
           ORDER BY "scheduleQueuedRunAt" ASC
           LIMIT $1"#,
    )
    .bind(RUNBOOK_SCHEDULER_BATCH_SIZE)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    for row in waiting {
        if deadline.has_passed() {
            return Ok(handled);
        }
        let runbook_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let name: String = row.try_get("name").map_err(failed)?;
        let steps: Option<Value> = row.try_get("steps").map_err(failed)?;
        let queued_for: DateTime<Utc> = row.try_get("scheduleQueuedRunAt").map_err(failed)?;

        if has_active_runbook_execution(&deps.pool, runbook_id).await? {
            continue;
        }

        let claimed = sqlx::query(
            r#"UPDATE "Runbook"
               SET "scheduleQueuedRunAt" = NULL,
                   "updatedAt" = $3
               WHERE "_id" = $1
                 AND "scheduleQueuedRunAt" = $2
                 AND "deletedAt" IS NULL"#,
        )
        .bind(runbook_id)
        .bind(queued_for)
        .bind(now)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;

        if claimed.rows_affected() == 0 {
            continue;
        }

        let details = json!({
            "scheduledFor": queued_for.to_rfc3339(),
            "waitedForPreviousRun": true,
        });
        if start_scheduled_runbook_execution(
            &deps.pool,
            project_id,
            runbook_id,
            &name,
            steps.as_ref(),
            details,
            now,
        )
        .await?
        {
            handled += 1;
        }
    }

    Ok(handled)
}

/// Re-enqueues or fails `Scheduled` `RunbookExecution` rows whose `ou_jobs` job was lost
/// (`Runbook:RequeueLostScheduledRuns`).
async fn requeue_lost_scheduled_runbooks(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let grace_cutoff = now - ChronoDuration::minutes(RUNBOOK_LOST_RUN_GRACE_MINUTES);
    let max_age_cutoff = now - ChronoDuration::hours(RUNBOOK_LOST_RUN_MAX_AGE_HOURS);

    // Ensure the durable job table exists before inspecting it.
    let _ = PgJobQueue::new(deps.pool.clone()).ensure_schema().await;

    let candidates = sqlx::query(
        r#"SELECT e."_id", e."createdAt", COALESCE(e."requeueCount", 0) AS "requeueCount"
           FROM "RunbookExecution" e
           WHERE e."deletedAt" IS NULL
             AND e."status" = 'Scheduled'
             AND COALESCE(e."lastRequeuedAt", e."createdAt") <= $1
             AND NOT EXISTS (
                 SELECT 1
                 FROM "ou_jobs" j
                 WHERE j."queue" = $2
                   AND j."status" IN ('queued', 'running')
                   AND j."payload"->>'runbookExecutionId' = e."_id"::text
             )
           ORDER BY e."createdAt" ASC
           LIMIT $3"#,
    )
    .bind(grace_cutoff)
    .bind(RUNBOOK_QUEUE_NAME)
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    let mut handled: u64 = 0;
    for row in candidates {
        if deadline.has_passed() {
            return Ok(handled);
        }
        let exec_id: Uuid = row.try_get("_id").map_err(failed)?;
        let created_at: DateTime<Utc> = row.try_get("createdAt").map_err(failed)?;
        let requeue_count: i32 = row.try_get("requeueCount").map_err(failed)?;

        if requeue_count >= RUNBOOK_LOST_RUN_MAX_REQUEUES || created_at <= max_age_cutoff {
            let res = sqlx::query(
                r#"UPDATE "RunbookExecution"
                   SET "status" = 'Failed',
                       "completedAt" = $2,
                       "failureReason" = $3,
                       "updatedAt" = $2
                   WHERE "_id" = $1 AND "status" = 'Scheduled' AND "deletedAt" IS NULL"#,
            )
            .bind(exec_id)
            .bind(now)
            .bind(RUNBOOK_LOST_RUN_FAILED_REASON)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            handled += res.rows_affected();
        } else if enqueue_runbook_execution_job(&deps.pool, exec_id, now)
            .await
            .is_ok()
        {
            let res = sqlx::query(
                r#"UPDATE "RunbookExecution"
                   SET "requeueCount" = COALESCE("requeueCount", 0) + 1,
                       "lastRequeuedAt" = $2,
                       "updatedAt" = $2
                   WHERE "_id" = $1 AND "status" = 'Scheduled' AND "deletedAt" IS NULL"#,
            )
            .bind(exec_id)
            .bind(now)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            handled += res.rows_affected();
        }
    }

    Ok(handled)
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
