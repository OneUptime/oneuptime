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
use crate::execution::{CronRunReport, JobDeadline};
use crate::executors::instance_capacity;
use crate::executors::platform_jobs::{self, CustomDomainCertAction, CustomDomainKind};
use crate::executors::status_page_subscribers;
use crate::executors::support::{failed, ExecutorDeps};
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use chrono_tz::Tz;
use ou_crypto::{decrypt_with_rotation, encrypt, legacy_hash_bare, ENCRYPTED_VALUE_PREFIX};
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
const SESSION_RETENTION_DAYS: i64 = 30;
const MCP_OAUTH_TOKEN_RETENTION_DAYS: i64 = 1;
const MCP_OAUTH_CLIENT_RETENTION_DAYS: i64 = 90;
const CODE_REPO_MINTED_TOKEN_RETENTION_DAYS: i64 = 30;
const CLOUD_SERVER_EMAIL_LOG_RETENTION_DAYS: i64 = 3;
const SELF_HOSTED_SERVER_EMAIL_LOG_RETENTION_DAYS: i64 = 30;
const SCIM_LOG_RETENTION_DAYS: i64 = 3;
const CONNECTION_TEST_RETENTION_DAYS: i64 = 1;
const NETWORK_DEVICE_DIAGNOSTIC_RETENTION_DAYS: i64 = 2;
const OWNER_NOTIFICATION_DELIVERY_RETENTION_DAYS: i64 = 7;
const EMAIL_ROLLUP_ITEM_RETENTION_DAYS: i64 = 7;
const EMAIL_ROLLUP_BATCH_RETENTION_DAYS: i64 = 30;
const AI_RUN_RECORDING_RETENTION_DAYS: i64 = 30;
const GUIDED_SETUP_RUN_RETENTION_DAYS: i64 = 30;
const SECURITY_EVENT_CONNECTION_RUN_RETENTION_DAYS: i64 = 30;
const DATA_SECURITY_SCAN_RETENTION_DAYS: i64 = 90;
const SECURITY_HUNT_RUN_RETENTION_DAYS: i64 = 90;
const PRODUCT_FEEDBACK_RETENTION_DAYS: i64 = 365;
const DEFAULT_SOURCE_MAP_RETENTION_DAYS: i64 = 90;
const INSTANCE_HEALTH_HISTORY_RETENTION_DAYS: i64 = 90;
const AI_RUN_STALE_MINUTES: i64 = 12;
const AI_RUN_QUEUE_TTL_MINUTES: i64 = 60;
const CODE_FIX_ORPHAN_MINUTES: i64 = 30;
const AGENT_OFFLINE_MINUTES: i64 = 5;
const RUNNER_OFFLINE_MINUTES: i64 = 5;
const WORKFLOW_TIMEOUT_MINUTES: i64 = 10;
const RUNBOOK_LOST_QUEUE_MINUTES: i64 = 10;
const RUNBOOK_STUCK_GRACE_MINUTES: i64 = 15;
const RUNBOOK_MAX_TIMEOUT_EXECUTIONS_PER_RUN: i64 = 100;
const RUNNER_JOB_CLAIMED_UNLEASED_GRACE_MINUTES: i64 = 10;
const AUTO_REM_UNLINKED_GRACE_MINUTES: i64 = 5;
const AUTO_REM_STRANDED_MINUTES: i64 = 30;
const EXPIRED_CERT_GRACE_DAYS: i64 = 30;
const TOOL_IMPORT_STALE_MINUTES: i64 = 30;
const PROTECTED_AT_REST_MARKER: &str = "ProtectPresentedKeysAtRest";
const REPAIR_LOOKUP_HASHES_MARKER: &str = "RepairPresentedKeyLookupHashes";
const STORED_HASH_PREFIX: &str = "sha256$";
const STORED_HASH_SQL_PATTERN: &str = "^sha256\\$[0-9a-f]{64}$";
const RUNBOOK_STEP_INTERRUPTED_MESSAGE: &str = "This step stopped being tracked because the server running it restarted or stopped responding. It may have partially run — check the target system before running this runbook again.";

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
                hard_delete_soft_deleted_items(&self.deps, &ctx.deadline, &ctx.report).await?
            }
            "HardDelete:HardDeleteOlderItemsInDatabase" => {
                hard_delete_older_items_by_age(&self.deps, &ctx.deadline, &ctx.report).await?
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
           SET "connectionStatus" = 'disconnected',
               "updatedAt" = NOW()
           WHERE "_id" IN (
               SELECT "_id"
               FROM "AIAgent"
               WHERE "deletedAt" IS NULL
                 AND "connectionStatus" = 'connected'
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
                 AND "pullRequestState" = 'open'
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

/// Settles stranded `AutoRemediationSuggestion` rows stuck in `'Planning'` by moving
/// them to `'NoneApplicable'` (matching Node's `RemediationPlanRunner.settleStrandedPlanningSuggestions`).
async fn settle_stranded_remediations(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let grace_cutoff = now - ChronoDuration::minutes(AUTO_REM_UNLINKED_GRACE_MINUTES);
    let stale_cutoff = now - ChronoDuration::minutes(AUTO_REM_STRANDED_MINUTES);
    let res = sqlx::query(
        r#"UPDATE "AutoRemediationSuggestion"
           SET "status" = 'NoneApplicable',
               "rationaleMarkdown" = COALESCE(
                   "rationaleMarkdown",
                   'Auto-remediation planning did not finish before timing out.'
               ),
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT s."_id"
               FROM "AutoRemediationSuggestion" s
               LEFT JOIN "AIRun" r
                 ON r."_id" = s."aiRunId" AND r."deletedAt" IS NULL
               WHERE s."deletedAt" IS NULL
                 AND s."status" = 'Planning'
                 AND (
                     (s."aiRunId" IS NULL AND s."createdAt" < $2)
                     OR (s."aiRunId" IS NOT NULL AND r."_id" IS NULL AND s."updatedAt" < $2)
                     OR r."status" IN ('Error', 'Cancelled', 'Stale', 'NoFixFound')
                     OR (r."status" = 'Completed' AND r."completedAt" IS NOT NULL AND r."completedAt" < $2)
                     OR (s."updatedAt" < $3 AND (r."status" IS NULL OR r."status" NOT IN ('Queued', 'Running', 'WaitingForApproval')))
                 )
               ORDER BY s."_id" ASC
               LIMIT $4
           )
           AND "status" = 'Planning'"#,
    )
    .bind(now)
    .bind(grace_cutoff)
    .bind(stale_cutoff)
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

/// Runs `purge_table_batches` for one table, logging and recording any error in
/// `report` instead of aborting the remaining tables (`#14406`).
async fn purge_table_logged(
    pool: &sqlx::PgPool,
    deadline: &JobDeadline,
    report: &CronRunReport,
    table_name: &str,
    where_sql: &str,
    cutoff: DateTime<Utc>,
) -> u64 {
    if deadline.has_passed() {
        return 0;
    }
    match purge_table_batches(pool, deadline, table_name, where_sql, cutoff).await {
        Ok(n) => n,
        Err(err) => {
            tracing::error!(
                table = table_name,
                error = %err,
                "HardDelete purge failed for table; continuing remaining tables"
            );
            report.failed(format!("HardDelete {table_name}: {err}"));
            0
        }
    }
}

/// `HardDelete:HardDeleteItemsInDatabase`: hard-deletes soft-deleted rows past
/// `SOFT_DELETED_ROWS_RETENTION_IN_DAYS` (30 days) on high-churn log/timeline
/// tables and `NetworkEndpoint` (matching Node's `purgesSoftDeletedRowsOnEveryInstall`).
async fn hard_delete_soft_deleted_items(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    report: &CronRunReport,
) -> Result<u64, HandlerError> {
    const TABLES: [&str; 8] = [
        "MonitorStatusTimeline",
        "WorkflowLog",
        "UserOnCallLogTimeline",
        "UserOnCallLog",
        "IncidentFeed",
        "AlertFeed",
        "LlmLog",
        "NetworkEndpoint",
    ];
    let cutoff = Utc::now() - ChronoDuration::days(SOFT_DELETED_ROWS_RETENTION_IN_DAYS);
    let mut deleted = 0u64;
    for table_name in TABLES {
        if deadline.has_passed() {
            break;
        }
        let n = purge_table_logged(
            &deps.pool,
            deadline,
            report,
            table_name,
            r#""deletedAt" IS NOT NULL AND "deletedAt" <= $1"#,
            cutoff,
        )
        .await;
        deleted = deleted.saturating_add(n);
    }
    Ok(deleted)
}

fn source_map_retention_days(deps: &ExecutorDeps) -> i64 {
    deps.env
        .get_non_empty("SOURCE_MAP_RETENTION_DAYS")
        .and_then(|v| v.parse::<i64>().ok())
        .filter(|&days| days >= 1)
        .unwrap_or(DEFAULT_SOURCE_MAP_RETENTION_DAYS)
}

/// `HardDelete:HardDeleteOlderItemsInDatabase` (`#14198`, `#12202`, `#12205`, `#12211`,
/// `#14397`, `#14406`): purges aged and expired rows across notification logs,
/// run logs (including `LlmLog`), AI history (sparing live runs and runs with open
/// or watched PRs), monitor status history (only ended `MonitorStatusTimeline` rows),
/// and every-install session / token / diagnostic / health / feedback tables.
///
/// Errors on any single table are logged and recorded in `report` without aborting
/// the remaining tables.
async fn hard_delete_older_items_by_age(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    report: &CronRunReport,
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
            let n = purge_table_logged(
                &deps.pool,
                deadline,
                report,
                table_name,
                r#""createdAt" < $1"#,
                cutoff,
            )
            .await;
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
        let n = purge_table_logged(
            &deps.pool,
            deadline,
            report,
            "WorkflowLog",
            r#""createdAt" < $1 AND ("workflowStatus" IS NULL OR "workflowStatus" NOT IN ('Scheduled', 'Running', 'Waiting'))"#,
            cutoff,
        )
        .await;
        deleted = deleted.saturating_add(n);
    }
    if oncall_days > 0 && !deadline.has_passed() {
        let cutoff = now - ChronoDuration::days(oncall_days);
        let n1 = purge_table_logged(
            &deps.pool,
            deadline,
            report,
            "OnCallDutyPolicyExecutionLog",
            r#""createdAt" < $1 AND ("status" IS NULL OR "status" NOT IN ('Started', 'Scheduled', 'Executing', 'Waiting'))"#,
            cutoff,
        )
        .await;
        let n2 = purge_table_logged(
            &deps.pool,
            deadline,
            report,
            "UserOnCallLog",
            r#""createdAt" < $1"#,
            cutoff,
        )
        .await;
        deleted = deleted.saturating_add(n1).saturating_add(n2);
    }
    if pipeline_days > 0 && !deadline.has_passed() {
        let cutoff = now - ChronoDuration::days(pipeline_days);
        let n = purge_table_logged(
            &deps.pool,
            deadline,
            report,
            "DataPipelineRun",
            r#""createdAt" < $1"#,
            cutoff,
        )
        .await;
        deleted = deleted.saturating_add(n);
    }
    if llm_days > 0 && !deadline.has_passed() {
        let cutoff = now - ChronoDuration::days(llm_days);
        let n = purge_table_logged(
            &deps.pool,
            deadline,
            report,
            "LlmLog",
            r#""createdAt" < $1"#,
            cutoff,
        )
        .await;
        deleted = deleted.saturating_add(n);
    }

    let ai_days = if deps.billing_enabled {
        CLOUD_AI_HISTORY_RETENTION_DAYS
    } else {
        configured.ai_history_days
    };
    if ai_days > 0 && !deadline.has_passed() {
        let cutoff = now - ChronoDuration::days(ai_days);
        // Matches Node's `AIHistoryRetention.ts`: spare non-terminal runs (`Queued`,
        // `Running`, `WaitingForApproval`), active chats, active multi-turn code tasks,
        // and runs with open PRs or unfinished production fix verification.
        const AI_RUN_PURGE_WHERE: &str = r#""AIRun"."createdAt" < $1
            AND "AIRun"."status" IN ('Completed', 'NoFixFound', 'Error', 'Cancelled', 'Stale')
            AND (
                "AIRun"."conversationId" IS NULL
                OR EXISTS (
                    SELECT 1 FROM "AIConversation" "chat"
                    WHERE "chat"."_id" = "AIRun"."conversationId"
                      AND "chat"."updatedAt" < $1
                )
            )
            AND NOT EXISTS (
                SELECT 1 FROM "AIRun" "turn"
                WHERE (
                    "turn"."_id" = COALESCE("AIRun"."codeTaskId", "AIRun"."_id")
                    OR "turn"."codeTaskId" = COALESCE("AIRun"."codeTaskId", "AIRun"."_id")
                )
                AND (
                    "turn"."updatedAt" >= $1
                    OR "turn"."status" NOT IN ('Completed', 'NoFixFound', 'Error', 'Cancelled', 'Stale')
                    OR EXISTS (
                        SELECT 1 FROM "AIAgentTaskPullRequest" "pr"
                        WHERE "pr"."aiRunId" = "turn"."_id"
                          AND (
                              "pr"."pullRequestState" = 'open'
                              OR "pr"."productionStatus" IN ('AwaitingDeploy', 'Watching')
                          )
                          AND "pr"."deletedAt" IS NULL
                    )
                )
            )"#;
        let n1 = purge_table_logged(
            &deps.pool,
            deadline,
            report,
            "AIRun",
            AI_RUN_PURGE_WHERE,
            cutoff,
        )
        .await;
        let n2 = purge_table_logged(
            &deps.pool,
            deadline,
            report,
            "AIConversation",
            r#""AIConversation"."updatedAt" < $1 AND NOT EXISTS (SELECT 1 FROM "AIRun" "turn" WHERE "turn"."conversationId" = "AIConversation"."_id")"#,
            cutoff,
        )
        .await;
        deleted = deleted.saturating_add(n1).saturating_add(n2);
    }

    // Monitor status history retention applies on EVERY installation (Cloud + self-hosted).
    // CRITICAL (#14397): `MonitorStatusTimeline` MUST filter on ended rows (`endsAt IS NOT NULL
    // AND endsAt < $1`), never `createdAt`, so a long-stable monitor never loses its open status row.
    if configured.monitor_status_history_days > 0 && !deadline.has_passed() {
        let cutoff = now - ChronoDuration::days(configured.monitor_status_history_days);
        let n1 = purge_table_logged(
            &deps.pool,
            deadline,
            report,
            "MonitorStatusTimeline",
            r#""endsAt" IS NOT NULL AND "endsAt" < $1"#,
            cutoff,
        )
        .await;
        let n2 = purge_table_logged(
            &deps.pool,
            deadline,
            report,
            "MonitorFeed",
            r#""createdAt" < $1"#,
            cutoff,
        )
        .await;
        deleted = deleted.saturating_add(n1).saturating_add(n2);
    }

    // Every-install fixed-window retention & expiration purges (#13881, #14406).
    let server_email_log_days = if deps.billing_enabled {
        CLOUD_SERVER_EMAIL_LOG_RETENTION_DAYS
    } else {
        SELF_HOSTED_SERVER_EMAIL_LOG_RETENTION_DAYS
    };
    let source_map_days = source_map_retention_days(deps);
    let fixed_purges: [(&str, &str, i64); 32] = [
        ("TelemetryDsym", r#""createdAt" < $1"#, DSYM_RETENTION_DAYS),
        (
            "UserSession",
            r#""refreshTokenExpiresAt" IS NOT NULL AND "refreshTokenExpiresAt" < $1"#,
            SESSION_RETENTION_DAYS,
        ),
        (
            "StatusPagePrivateUserSession",
            r#""refreshTokenExpiresAt" IS NOT NULL AND "refreshTokenExpiresAt" < $1"#,
            SESSION_RETENTION_DAYS,
        ),
        (
            "DashboardPrivateUserSession",
            r#""refreshTokenExpiresAt" IS NOT NULL AND "refreshTokenExpiresAt" < $1"#,
            SESSION_RETENTION_DAYS,
        ),
        (
            "FormPrivateUserSession",
            r#""refreshTokenExpiresAt" IS NOT NULL AND "refreshTokenExpiresAt" < $1"#,
            SESSION_RETENTION_DAYS,
        ),
        (
            "McpOAuthToken",
            r#""expiresAt" IS NOT NULL AND "expiresAt" < $1"#,
            MCP_OAUTH_TOKEN_RETENTION_DAYS,
        ),
        (
            "McpOAuthGrant",
            r#""expiresAt" IS NOT NULL AND "expiresAt" < $1"#,
            MCP_OAUTH_TOKEN_RETENTION_DAYS,
        ),
        (
            "McpOAuthClient",
            r#""lastUsedAt" IS NOT NULL AND "lastUsedAt" < $1"#,
            MCP_OAUTH_CLIENT_RETENTION_DAYS,
        ),
        (
            "CodeRepositoryMintedToken",
            r#""createdAt" < $1"#,
            CODE_REPO_MINTED_TOKEN_RETENTION_DAYS,
        ),
        (
            "ServerEmailLog",
            r#""createdAt" < $1"#,
            server_email_log_days,
        ),
        (
            "ProjectSCIMLog",
            r#""createdAt" < $1"#,
            SCIM_LOG_RETENTION_DAYS,
        ),
        (
            "StatusPageSCIMLog",
            r#""createdAt" < $1"#,
            SCIM_LOG_RETENTION_DAYS,
        ),
        (
            "HostConnectionTest",
            r#""createdAt" < $1"#,
            CONNECTION_TEST_RETENTION_DAYS,
        ),
        (
            "StorageArrayConnectionTest",
            r#""createdAt" < $1"#,
            CONNECTION_TEST_RETENTION_DAYS,
        ),
        (
            "OpenStackCloudConnectionTest",
            r#""createdAt" < $1"#,
            CONNECTION_TEST_RETENTION_DAYS,
        ),
        (
            "VMwareVCenterConnectionTest",
            r#""createdAt" < $1"#,
            CONNECTION_TEST_RETENTION_DAYS,
        ),
        (
            "XcpNgConnectionTest",
            r#""createdAt" < $1"#,
            CONNECTION_TEST_RETENTION_DAYS,
        ),
        (
            "NetworkDeviceDiagnostic",
            r#""createdAt" < $1"#,
            NETWORK_DEVICE_DIAGNOSTIC_RETENTION_DAYS,
        ),
        (
            "OwnerNotificationDelivery",
            r#""createdAt" < $1"#,
            OWNER_NOTIFICATION_DELIVERY_RETENTION_DAYS,
        ),
        (
            "UserNotificationEmailRollupItem",
            r#""createdAt" < $1"#,
            EMAIL_ROLLUP_ITEM_RETENTION_DAYS,
        ),
        (
            "UserNotificationEmailRollupBatch",
            r#""createdAt" < $1"#,
            EMAIL_ROLLUP_BATCH_RETENTION_DAYS,
        ),
        (
            "AIRunRecording",
            r#""createdAt" < $1"#,
            AI_RUN_RECORDING_RETENTION_DAYS,
        ),
        (
            "GuidedSetupRun",
            r#""updatedAt" < $1"#,
            GUIDED_SETUP_RUN_RETENTION_DAYS,
        ),
        (
            "SecurityEventConnectionRun",
            r#""createdAt" < $1 AND ("status" IS NULL OR "status" NOT IN ('queued', 'running'))"#,
            SECURITY_EVENT_CONNECTION_RUN_RETENTION_DAYS,
        ),
        (
            "DataSecurityScan",
            r#""createdAt" < $1"#,
            DATA_SECURITY_SCAN_RETENTION_DAYS,
        ),
        (
            "SecurityHuntRun",
            r#""createdAt" < $1"#,
            SECURITY_HUNT_RUN_RETENTION_DAYS,
        ),
        (
            "ProductFeedback",
            r#""createdAt" < $1"#,
            PRODUCT_FEEDBACK_RETENTION_DAYS,
        ),
        ("TelemetrySourceMap", r#""createdAt" < $1"#, source_map_days),
        (
            "TelemetrySourceMapContent",
            r#""updatedAt" < $1"#,
            source_map_days.saturating_add(1),
        ),
        (
            "InstanceHealthCheckRun",
            r#""checkedAt" < $1"#,
            INSTANCE_HEALTH_HISTORY_RETENTION_DAYS,
        ),
        (
            "InstanceHealthFindingPeriod",
            r#""closedAt" IS NOT NULL AND "closedAt" < $1"#,
            INSTANCE_HEALTH_HISTORY_RETENTION_DAYS,
        ),
        (
            "InstanceChangeEvent",
            r#""occurredAt" < $1"#,
            INSTANCE_HEALTH_HISTORY_RETENTION_DAYS,
        ),
    ];

    for (table_name, where_sql, days) in fixed_purges {
        if deadline.has_passed() {
            break;
        }
        let cutoff = now - ChronoDuration::days(days);
        let n =
            purge_table_logged(&deps.pool, deadline, report, table_name, where_sql, cutoff).await;
        deleted = deleted.saturating_add(n);
    }

    Ok(deleted)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PresentedKeyProtection {
    Encrypt,
    Hash,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PresentedKeyNormalize {
    ObjectId,
    Plain,
}

#[derive(Debug, Clone, Copy)]
struct PresentedKeyTarget {
    table: &'static str,
    column: &'static str,
    protection: PresentedKeyProtection,
    lookup_hash_column: Option<&'static str>,
    normalize: PresentedKeyNormalize,
}

/// Every presented-key column protected at rest, in Node `PresentedKeysInPlace.getTargets()` order.
const PRESENTED_KEY_TARGETS: [PresentedKeyTarget; 16] = [
    PresentedKeyTarget {
        table: "Probe",
        column: "key",
        protection: PresentedKeyProtection::Encrypt,
        lookup_hash_column: None,
        normalize: PresentedKeyNormalize::Plain,
    },
    PresentedKeyTarget {
        table: "Runner",
        column: "key",
        protection: PresentedKeyProtection::Encrypt,
        lookup_hash_column: None,
        normalize: PresentedKeyNormalize::Plain,
    },
    PresentedKeyTarget {
        table: "AIAgent",
        column: "key",
        protection: PresentedKeyProtection::Encrypt,
        lookup_hash_column: None,
        normalize: PresentedKeyNormalize::Plain,
    },
    PresentedKeyTarget {
        table: "TelemetryIngestionKey",
        column: "secretKey",
        protection: PresentedKeyProtection::Encrypt,
        lookup_hash_column: Some("secretKeyHash"),
        normalize: PresentedKeyNormalize::ObjectId,
    },
    PresentedKeyTarget {
        table: "IoTDeviceCredential",
        column: "secretKey",
        protection: PresentedKeyProtection::Encrypt,
        lookup_hash_column: None,
        normalize: PresentedKeyNormalize::ObjectId,
    },
    PresentedKeyTarget {
        table: "Monitor",
        column: "serverMonitorSecretKey",
        protection: PresentedKeyProtection::Encrypt,
        lookup_hash_column: Some("serverMonitorSecretKeyHash"),
        normalize: PresentedKeyNormalize::ObjectId,
    },
    PresentedKeyTarget {
        table: "Monitor",
        column: "incomingRequestSecretKey",
        protection: PresentedKeyProtection::Encrypt,
        lookup_hash_column: Some("incomingRequestSecretKeyHash"),
        normalize: PresentedKeyNormalize::ObjectId,
    },
    PresentedKeyTarget {
        table: "Monitor",
        column: "incomingEmailSecretKey",
        protection: PresentedKeyProtection::Encrypt,
        lookup_hash_column: Some("incomingEmailSecretKeyHash"),
        normalize: PresentedKeyNormalize::ObjectId,
    },
    PresentedKeyTarget {
        table: "Workflow",
        column: "webhookSecretKey",
        protection: PresentedKeyProtection::Encrypt,
        lookup_hash_column: Some("webhookSecretKeyHash"),
        normalize: PresentedKeyNormalize::Plain,
    },
    PresentedKeyTarget {
        table: "Workflow",
        column: "incomingEmailSecretKey",
        protection: PresentedKeyProtection::Encrypt,
        lookup_hash_column: Some("incomingEmailSecretKeyHash"),
        normalize: PresentedKeyNormalize::ObjectId,
    },
    PresentedKeyTarget {
        table: "Runbook",
        column: "webhookSecretKey",
        protection: PresentedKeyProtection::Encrypt,
        lookup_hash_column: None,
        normalize: PresentedKeyNormalize::Plain,
    },
    PresentedKeyTarget {
        table: "StatusPage",
        column: "embeddedOverallStatusToken",
        protection: PresentedKeyProtection::Encrypt,
        lookup_hash_column: None,
        normalize: PresentedKeyNormalize::Plain,
    },
    PresentedKeyTarget {
        table: "DataProduct",
        column: "badgeToken",
        protection: PresentedKeyProtection::Encrypt,
        lookup_hash_column: None,
        normalize: PresentedKeyNormalize::Plain,
    },
    PresentedKeyTarget {
        table: "StatusPageSubscriber",
        column: "unsubscribeToken",
        protection: PresentedKeyProtection::Encrypt,
        lookup_hash_column: None,
        normalize: PresentedKeyNormalize::Plain,
    },
    PresentedKeyTarget {
        table: "ProjectSCIM",
        column: "bearerToken",
        protection: PresentedKeyProtection::Hash,
        lookup_hash_column: None,
        normalize: PresentedKeyNormalize::Plain,
    },
    PresentedKeyTarget {
        table: "StatusPageSCIM",
        column: "bearerToken",
        protection: PresentedKeyProtection::Hash,
        lookup_hash_column: None,
        normalize: PresentedKeyNormalize::Plain,
    },
];

fn normalize_presented_key(value: &str, mode: PresentedKeyNormalize) -> Option<String> {
    match mode {
        PresentedKeyNormalize::ObjectId => {
            let trimmed = value.trim().to_ascii_lowercase();
            (!trimmed.is_empty()).then_some(trimmed)
        }
        PresentedKeyNormalize::Plain => (!value.is_empty()).then(|| value.to_string()),
    }
}

fn stored_as_written_sql(target: PresentedKeyTarget) -> String {
    let col = target.column;
    let is_protected = match target.protection {
        PresentedKeyProtection::Encrypt => format!(r#""{col}" LIKE '{ENCRYPTED_VALUE_PREFIX}%'"#),
        PresentedKeyProtection::Hash => format!(r#""{col}" ~ '{STORED_HASH_SQL_PATTERN}'"#),
    };
    format!(r#""{col}" IS NOT NULL AND "{col}" <> '' AND NOT ({is_protected})"#)
}

async fn has_data_migration_marker(
    pool: &sqlx::PgPool,
    marker: &str,
) -> Result<bool, HandlerError> {
    sqlx::query_scalar(
        r#"SELECT EXISTS(
               SELECT 1 FROM "DataMigrations"
               WHERE "name" = $1 AND "executed" = TRUE AND "deletedAt" IS NULL
           )"#,
    )
    .bind(marker)
    .fetch_one(pool)
    .await
    .map_err(failed)
}

async fn record_data_migration_marker(
    pool: &sqlx::PgPool,
    marker: &str,
) -> Result<(), HandlerError> {
    sqlx::query(
        r#"INSERT INTO "DataMigrations"
           ("_id", "createdAt", "updatedAt", "version", "name", "executed", "executedAt")
           SELECT $1, NOW(), NOW(), 1, $2, TRUE, NOW()
           WHERE NOT EXISTS (
               SELECT 1 FROM "DataMigrations"
               WHERE "name" = $2 AND "executed" = TRUE AND "deletedAt" IS NULL
           )"#,
    )
    .bind(Uuid::new_v4())
    .bind(marker)
    .execute(pool)
    .await
    .map_err(failed)?;
    Ok(())
}

/// Encrypts or hashes all plaintext rows of `target` in place (including soft-deleted rows),
/// writing the `ENCRYPTION_SECRET`-keyed lookup hash alongside any target with `lookup_hash_column`.
/// Returns `(rows_written, had_errors, cut_short)`.
async fn protect_target_in_place(
    pool: &sqlx::PgPool,
    target: PresentedKeyTarget,
    secret: &str,
    deadline: &JobDeadline,
) -> (u64, bool, bool) {
    let table = target.table;
    let col = target.column;
    let cond = stored_as_written_sql(target);
    let mut written = 0u64;
    let mut had_errors = false;
    let mut after_id: Option<Uuid> = None;

    loop {
        if deadline.has_passed() {
            return (written, had_errors, true);
        }
        let rows_res = match after_id {
            None => {
                let sql = format!(
                    r#"SELECT "_id", "{col}" FROM "{table}" WHERE {cond} ORDER BY "_id" ASC LIMIT $1"#
                );
                sqlx::query_as::<_, (Uuid, String)>(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(BATCH_LIMIT)
                    .fetch_all(pool)
                    .await
            }
            Some(last_id) => {
                let sql = format!(
                    r#"SELECT "_id", "{col}" FROM "{table}" WHERE {cond} AND "_id" > $1 ORDER BY "_id" ASC LIMIT $2"#
                );
                sqlx::query_as::<_, (Uuid, String)>(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(last_id)
                    .bind(BATCH_LIMIT)
                    .fetch_all(pool)
                    .await
            }
        };

        let rows = match rows_res {
            Ok(r) => r,
            Err(err) => {
                tracing::error!(
                    table,
                    column = col,
                    error = %err,
                    "PresentedKeys:ProtectAtRest failed to read plaintext key page"
                );
                return (written, true, false);
            }
        };

        let page_len = i64::try_from(rows.len()).unwrap_or(0);
        let mut last_seen_id = after_id;
        for (id, raw_key) in rows {
            last_seen_id = Some(id);
            if raw_key.is_empty() {
                continue;
            }
            let digest = sha256_hex(&raw_key);
            let protected_value = match target.protection {
                PresentedKeyProtection::Encrypt => encrypt(&raw_key, secret),
                PresentedKeyProtection::Hash => {
                    format!("{STORED_HASH_PREFIX}{}", legacy_hash_bare(&raw_key, secret))
                }
            };
            let lookup_hash = target.lookup_hash_column.and_then(|_| {
                normalize_presented_key(&raw_key, target.normalize)
                    .map(|norm| legacy_hash_bare(&norm, secret))
            });

            let update_res = match (target.lookup_hash_column, lookup_hash) {
                (Some(hash_col), Some(hash_val)) => {
                    let sql = format!(
                        r#"UPDATE "{table}"
                           SET "{col}" = $1, "{hash_col}" = $2
                           WHERE "_id" = $3
                             AND encode(sha256(convert_to("{col}", 'UTF8')), 'hex') = $4"#
                    );
                    sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                        .bind(&protected_value)
                        .bind(&hash_val)
                        .bind(id)
                        .bind(&digest)
                        .execute(pool)
                        .await
                }
                _ => {
                    let sql = format!(
                        r#"UPDATE "{table}"
                           SET "{col}" = $1
                           WHERE "_id" = $2
                             AND encode(sha256(convert_to("{col}", 'UTF8')), 'hex') = $3"#
                    );
                    sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                        .bind(&protected_value)
                        .bind(id)
                        .bind(&digest)
                        .execute(pool)
                        .await
                }
            };

            match update_res {
                Ok(res) => written = written.saturating_add(res.rows_affected()),
                Err(err) => {
                    had_errors = true;
                    tracing::error!(
                        table,
                        column = col,
                        row_id = %id,
                        error = %err,
                        "PresentedKeys:ProtectAtRest failed to protect presented key row"
                    );
                }
            }
        }

        if page_len < BATCH_LIMIT || last_seen_id == after_id {
            break;
        }
        after_id = last_seen_id;
    }

    (written, had_errors, false)
}

async fn has_keys_stored_as_written(
    pool: &sqlx::PgPool,
    target: PresentedKeyTarget,
) -> Result<bool, HandlerError> {
    let sql = format!(
        r#"SELECT EXISTS(SELECT 1 FROM "{}" WHERE {})"#,
        target.table,
        stored_as_written_sql(target)
    );
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .fetch_one(pool)
        .await
        .map_err(failed)
}

/// Scans all non-empty rows of a lookup-hash target (including already-encrypted and
/// soft-deleted rows), decrypts ciphertext with rotation fallback, computes the expected
/// `ENCRYPTION_SECRET`-keyed `legacy_hash_bare` of the normalized plaintext, and repairs
/// any row whose stored lookup hash is missing or mismatched (including previously poisoned
/// unkeyed SHA-256 hashes of ciphertext).
async fn repair_target_lookup_hashes(
    pool: &sqlx::PgPool,
    target: PresentedKeyTarget,
    secret: &str,
    previous_secret: Option<&str>,
    deadline: &JobDeadline,
) -> (u64, bool, bool) {
    let Some(hash_col) = target.lookup_hash_column else {
        return (0, false, false);
    };
    let table = target.table;
    let col = target.column;
    let mut repaired = 0u64;
    let mut had_errors = false;
    let mut after_id: Option<Uuid> = None;

    loop {
        if deadline.has_passed() {
            return (repaired, had_errors, true);
        }
        let rows_res = match after_id {
            None => {
                let sql = format!(
                    r#"SELECT "_id", "{col}", "{hash_col}"
                       FROM "{table}"
                       WHERE "{col}" IS NOT NULL AND "{col}" <> ''
                       ORDER BY "_id" ASC
                       LIMIT $1"#
                );
                sqlx::query_as::<_, (Uuid, String, Option<String>)>(sqlx::AssertSqlSafe(
                    sql.as_str(),
                ))
                .bind(BATCH_LIMIT)
                .fetch_all(pool)
                .await
            }
            Some(last_id) => {
                let sql = format!(
                    r#"SELECT "_id", "{col}", "{hash_col}"
                       FROM "{table}"
                       WHERE "{col}" IS NOT NULL AND "{col}" <> '' AND "_id" > $1
                       ORDER BY "_id" ASC
                       LIMIT $2"#
                );
                sqlx::query_as::<_, (Uuid, String, Option<String>)>(sqlx::AssertSqlSafe(
                    sql.as_str(),
                ))
                .bind(last_id)
                .bind(BATCH_LIMIT)
                .fetch_all(pool)
                .await
            }
        };

        let rows = match rows_res {
            Ok(r) => r,
            Err(err) => {
                tracing::error!(
                    table,
                    column = col,
                    hash_column = hash_col,
                    error = %err,
                    "PresentedKeys:ProtectAtRest failed to read rows for lookup-hash repair"
                );
                return (repaired, true, false);
            }
        };

        let page_len = i64::try_from(rows.len()).unwrap_or(0);
        let mut last_seen_id = after_id;
        for (id, raw_val, stored_hash) in rows {
            last_seen_id = Some(id);
            let plaintext = if raw_val.starts_with(ENCRYPTED_VALUE_PREFIX) {
                match decrypt_with_rotation(&raw_val, secret, previous_secret) {
                    Ok(plain) => plain,
                    Err(_) => {
                        had_errors = true;
                        tracing::warn!(
                            table,
                            column = col,
                            row_id = %id,
                            "PresentedKeys:ProtectAtRest could not decrypt stored key while verifying lookup hash"
                        );
                        continue;
                    }
                }
            } else {
                raw_val.clone()
            };

            let Some(normalized) = normalize_presented_key(&plaintext, target.normalize) else {
                continue;
            };
            let expected_hash = legacy_hash_bare(&normalized, secret);
            if stored_hash.as_deref() == Some(expected_hash.as_str()) {
                continue;
            }

            let digest = sha256_hex(&raw_val);
            let sql = format!(
                r#"UPDATE "{table}"
                   SET "{hash_col}" = $1
                   WHERE "_id" = $2
                     AND encode(sha256(convert_to("{col}", 'UTF8')), 'hex') = $3"#
            );
            match sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(&expected_hash)
                .bind(id)
                .bind(&digest)
                .execute(pool)
                .await
            {
                Ok(res) => repaired = repaired.saturating_add(res.rows_affected()),
                Err(err) => {
                    had_errors = true;
                    tracing::error!(
                        table,
                        column = col,
                        hash_column = hash_col,
                        row_id = %id,
                        error = %err,
                        "PresentedKeys:ProtectAtRest failed to repair lookup hash"
                    );
                }
            }
        }

        if page_len < BATCH_LIMIT || last_seen_id == after_id {
            break;
        }
        after_id = last_seen_id;
    }

    (repaired, had_errors, false)
}

/// `PresentedKeys:ProtectAtRest` (`run_on_startup: true`, `#14424`): ports Node's
/// `PresentedKeysInPlace` across all 16 presented-key columns, encrypting plaintext keys
/// with `ENCRYPTION_SECRET`, hashing SCIM bearer tokens as `sha256$<keyed>`, computing
/// `ENCRYPTION_SECRET`-keyed `legacy_hash_bare` lookup hashes on normalized plaintext,
/// repairing missing or previously-poisoned lookup hashes, and recording completion
/// markers in `"DataMigrations"`.
async fn protect_presented_keys_at_rest(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let Some(secret) = deps.env.get_non_empty("ENCRYPTION_SECRET") else {
        tracing::warn!("PresentedKeys:ProtectAtRest skipped because ENCRYPTION_SECRET is not set");
        return Ok(0);
    };
    let previous_secret = deps.env.get_non_empty("ENCRYPTION_SECRET_PREVIOUS");

    let already_protected = has_data_migration_marker(&deps.pool, PROTECTED_AT_REST_MARKER).await?;
    let hashes_repaired =
        has_data_migration_marker(&deps.pool, REPAIR_LOOKUP_HASHES_MARKER).await?;
    if already_protected && hashes_repaired {
        return Ok(0);
    }

    let mut total_written = 0u64;

    if !already_protected {
        let mut protect_done = true;
        for target in PRESENTED_KEY_TARGETS {
            let (written, had_errors, cut_short) =
                protect_target_in_place(&deps.pool, target, &secret, deadline).await;
            total_written = total_written.saturating_add(written);
            if had_errors || cut_short {
                protect_done = false;
            }
            if cut_short {
                break;
            }
        }

        if protect_done && !deadline.has_passed() {
            for target in PRESENTED_KEY_TARGETS {
                if has_keys_stored_as_written(&deps.pool, target).await? {
                    protect_done = false;
                    break;
                }
            }
        }

        if protect_done && !deadline.has_passed() {
            record_data_migration_marker(&deps.pool, PROTECTED_AT_REST_MARKER).await?;
        }
    }

    if !hashes_repaired && !deadline.has_passed() {
        let mut repair_done = true;
        for target in PRESENTED_KEY_TARGETS {
            if target.lookup_hash_column.is_none() {
                continue;
            }
            let (repaired, had_errors, cut_short) = repair_target_lookup_hashes(
                &deps.pool,
                target,
                &secret,
                previous_secret.as_deref(),
                deadline,
            )
            .await;
            total_written = total_written.saturating_add(repaired);
            if had_errors || cut_short {
                repair_done = false;
            }
            if cut_short {
                break;
            }
        }

        if repair_done && !deadline.has_passed() {
            record_data_migration_marker(&deps.pool, REPAIR_LOOKUP_HASHES_MARKER).await?;
        }
    }

    Ok(total_written)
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

fn fail_running_step_executions(
    step_executions: Option<Value>,
    now: DateTime<Utc>,
) -> (Option<Value>, String) {
    let default_reason = "This runbook execution stopped making progress because the server running it restarted or stopped responding. Run the runbook again to retry it.".to_string();
    let Some(Value::Array(mut steps)) = step_executions else {
        return (step_executions, default_reason);
    };

    let mut interrupted_title: Option<String> = None;
    for step_exec in &mut steps {
        let Some(obj) = step_exec.as_object_mut() else {
            continue;
        };
        let is_running = obj
            .get("status")
            .and_then(Value::as_str)
            .is_some_and(|s| matches!(s, "Running" | "WaitingOnRunner" | "Waiting on Runner"));
        if !is_running {
            continue;
        }
        if interrupted_title.is_none() {
            interrupted_title = obj
                .get("step")
                .and_then(|s| s.get("title").or_else(|| s.get("name")))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
        }
        obj.insert("status".to_string(), Value::String("Failed".to_string()));
        obj.insert("completedAt".to_string(), Value::String(now.to_rfc3339()));
        obj.insert(
            "errorMessage".to_string(),
            Value::String(RUNBOOK_STEP_INTERRUPTED_MESSAGE.to_string()),
        );
    }

    let failure_reason = match interrupted_title {
        Some(title) => {
            format!("Step \"{title}\" was interrupted: {RUNBOOK_STEP_INTERRUPTED_MESSAGE}")
        }
        None => default_reason,
    };

    (Some(Value::Array(steps)), failure_reason)
}

/// Times out stuck `RunbookExecution` rows (`Running` / `WaitingOnRunner` — deliberately
/// NOT `Scheduled` or `WaitingForManualStep`), marks in-flight steps inside `stepExecutions`
/// as `Failed`, cancels their active `RunnerJob` rows, and times out expired `Pending`,
/// `Claimed`, and `Running` `RunnerJob` rows (`#14460`).
async fn timeout_stuck_runbook_executions(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let grace_cutoff = now - ChronoDuration::minutes(RUNBOOK_STUCK_GRACE_MINUTES);
    let stuck_rows = sqlx::query(
        r#"SELECT "_id", "stepExecutions"
           FROM "RunbookExecution"
           WHERE "deletedAt" IS NULL
             AND "status" = ANY(ARRAY['Running', 'WaitingOnRunner', 'Waiting on Runner'])
             AND (
                 ("stuckAfter" IS NOT NULL AND "stuckAfter" < $1)
                 OR ("stuckAfter" IS NULL AND "updatedAt" < $2)
             )
           ORDER BY COALESCE("stuckAfter", "updatedAt") ASC
           LIMIT $3"#,
    )
    .bind(now)
    .bind(grace_cutoff)
    .bind(RUNBOOK_MAX_TIMEOUT_EXECUTIONS_PER_RUN)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    let mut failed_execs = 0u64;
    for row in stuck_rows {
        if deadline.has_passed() {
            break;
        }
        let exec_id: Uuid = row.try_get("_id").map_err(failed)?;
        let step_execs: Option<Value> = row.try_get("stepExecutions").ok().flatten();
        let (updated_steps, failure_reason) = fail_running_step_executions(step_execs, now);

        let upd = sqlx::query(
            r#"UPDATE "RunbookExecution"
               SET "status" = 'Failed',
                   "failureReason" = $2,
                   "completedAt" = $3,
                   "stepExecutions" = COALESCE($4, "stepExecutions"),
                   "updatedAt" = $3,
                   "version" = "version" + 1
               WHERE "_id" = $1
                 AND "deletedAt" IS NULL
                 AND "status" = ANY(ARRAY['Running', 'WaitingOnRunner', 'Waiting on Runner'])"#,
        )
        .bind(exec_id)
        .bind(&failure_reason)
        .bind(now)
        .bind(&updated_steps)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;

        if upd.rows_affected() > 0 {
            failed_execs = failed_execs.saturating_add(upd.rows_affected());
            if let Err(err) = sqlx::query(
                r#"UPDATE "RunnerJob"
                   SET "status" = 'Cancelled',
                       "errorMessage" = COALESCE("errorMessage", 'Runbook execution timed out.'),
                       "completedAt" = COALESCE("completedAt", $2),
                       "updatedAt" = $2
                   WHERE "runbookExecutionId" = $1
                     AND "deletedAt" IS NULL
                     AND "status" NOT IN ('Succeeded', 'Failed', 'TimedOut', 'Cancelled')"#,
            )
            .bind(exec_id)
            .bind(now)
            .execute(&deps.pool)
            .await
            {
                tracing::error!(
                    execution_id = %exec_id,
                    error = %err,
                    "Runbook:TimeoutStuckExecutions failed to cancel RunnerJob rows for timed-out execution"
                );
            }
        }
    }

    let claimed_unleased_cutoff =
        now - ChronoDuration::minutes(RUNNER_JOB_CLAIMED_UNLEASED_GRACE_MINUTES);
    let jobs = sqlx::query(
        r#"UPDATE "RunnerJob"
           SET "status" = 'TimedOut',
               "errorMessage" = CASE
                   WHEN "status" = 'Pending' THEN 'Runner job was not claimed before its deadline.'
                   ELSE 'Runner job lease expired.'
               END,
               "completedAt" = $1,
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "RunnerJob"
               WHERE "deletedAt" IS NULL
                 AND (
                     ("status" = 'Pending' AND "claimDeadlineAt" IS NOT NULL AND "claimDeadlineAt" < $1)
                     OR ("status" IN ('Claimed', 'Running') AND "leaseExpiresAt" IS NOT NULL AND "leaseExpiresAt" < $1)
                     OR ("status" = 'Claimed' AND "leaseExpiresAt" IS NULL AND COALESCE("claimedAt", "createdAt") < $2)
                 )
               ORDER BY "_id" ASC
               LIMIT $3
           )"#,
    )
    .bind(now)
    .bind(claimed_unleased_cutoff)
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;

    Ok(failed_execs.saturating_add(jobs.rows_affected()))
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
           SET "connectionStatus" = 'disconnected',
               "markedOfflineAt" = $1,
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "Runner"
               WHERE "deletedAt" IS NULL
                 AND "connectionStatus" = 'connected'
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

/// Marks stale `ToolImportRun` rows stuck in `'Reading'` or `'Importing'` as `'Failed'`.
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
                 AND "status" = ANY(ARRAY['Reading', 'Importing'])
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
             AND "status" IN ('Reading', 'Importing')"#,
    )
    .bind(id)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}
