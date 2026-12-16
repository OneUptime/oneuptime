//! Production executors for AI, AI Chat, AI Insights, AutoRemediation,
//! InstanceHealth, ServerAlerts, Maintenance (HardDelete), Platform, Workflow,
//! Runbook, Runner, Certificates, and Integrations (13 domains, 68 core jobs).
//!
//! The `run_on_startup` jobs in these domains (`CoreSSL:EnsurePrimaryHostCertificate`,
//! `CredentialsAtRest:EncryptInPlace`, `PresentedKeys:ProtectAtRest`,
//! `ShownImages:RecordMissedDuringUpgrade`) execute purely against local
//! Postgres/env with zero outbound internet calls and finish in milliseconds on
//! an empty baseline database. `InstanceUpdate:CheckForNewVersion` also runs on
//! startup, as Node's did: it asks GitHub (`LATEST_RELEASE_CHECK_URL`,
//! `SECURITY_ADVISORIES_CHECK_URL`) at most once in 12 hours, and not within 60
//! minutes of any try, unless `DISABLE_UPDATE_CHECK` is set (see
//! [`crate::update_check`]).

use crate::catalog::{
    DomainExecutorRegistry, DomainJobExecutor, JobDomain, JobExecutionResult, JobSpec,
};
use crate::cron::{CronExpression, HandlerError, WorkerJobContext};
use crate::execution::{CronRunReport, JobDeadline};
use crate::executors::code_fix_queue;
use crate::executors::platform_jobs::{self, CustomDomainCertAction, CustomDomainKind};
use crate::executors::status_page_subscribers;
use crate::executors::support::{failed, ExecutorDeps, InvestigationAdmission};
use crate::executors::{finding_alerts, health_record, instance_capacity};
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
const AI_RUN_QUEUE_TTL_MINUTES: i64 = 30;
const AGENT_OFFLINE_MINUTES: i64 = 3;
const AI_AGENT_BRIDGE_OFFLINE_MINUTES: i64 = 5;
const RUNNER_OFFLINE_MINUTES: i64 = 5;
const WORKFLOW_TIMEOUT_MINUTES: i64 = 10;
const RUNBOOK_LOST_QUEUE_MINUTES: i64 = 10;
const RUNBOOK_STUCK_GRACE_MINUTES: i64 = 15;
const RUNBOOK_MAX_TIMEOUT_EXECUTIONS_PER_RUN: i64 = 100;
const RUNNER_JOB_CLAIMED_UNLEASED_GRACE_MINUTES: i64 = 10;
const AUTO_REM_UNLINKED_GRACE_MINUTES: i64 = 5;
const AUTO_REM_STRANDED_MINUTES: i64 = 30;
const DEFAULT_VERIFICATION_WINDOW_MINUTES: i64 = 15;
const EXPIRED_CERT_GRACE_DAYS: i64 = 30;
const TOOL_IMPORT_STALE_MINUTES: i64 = 30;
const TOOL_IMPORT_REVIEW_EXPIRES_HOURS: i64 = 24;
const MONITOR_TEST_RETENTION_DAYS: i64 = 2;
const MONITOR_STATUS_KEPT_HISTORY_DAYS: i64 = 90;
const CLOUD_MONITOR_FEED_RETENTION_DAYS: i64 = 3 * 365;
const CLOUD_SHORT_LINK_RETENTION_DAYS: i64 = 3;
const CLOUD_WORKSPACE_LIVE_MESSAGE_RETENTION_DAYS: i64 = 90;
const CLOUD_DATA_SECURITY_AI_DECISION_RETENTION_DAYS: i64 = 365;
const AI_INVESTIGATION_QUEUE_NAME: &str = "AIInvestigation";
const AI_INVESTIGATION_JOB_NAME: &str = "RunAIInvestigation";
const RULE_WAIT_BATCH_SIZE: i64 = 50;
const LIMIT_CATCH_UP_PROJECT_LOOKBACK_HOURS: i64 = 48;
const LIMIT_CATCH_UP_WINDOW_HOURS: i64 = 24;
const LIMIT_CATCH_UP_BATCH_SIZE: i64 = 10;
const QUEUED_INVESTIGATION_DISPATCH_LIMIT: i64 = 50;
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
                code_fix_queue::fail_orphaned_queued_runs(&self.deps, &ctx.deadline).await?
            }
            "AIAgent:UpdateConnectionStatus" => {
                update_ai_agent_connection_status(&self.deps, &ctx.deadline).await?
            }
            "AIAgent:RevokeMintedRepositoryTokens" => {
                revoke_minted_repository_tokens(&self.deps, &ctx.deadline).await?
            }
            "AIAgent:SyncPullRequestStates" => {
                sync_pull_request_states(&self.deps, &ctx.deadline).await?
            }
            "AIAgent:FindPullRequestsToReviewInProduction" => {
                find_pull_requests_to_review_in_production(&self.deps, &ctx.deadline).await?
            }
            "AIAgent:ReportGitHubRunOutcomes" => {
                report_github_run_outcomes(&self.deps, &ctx.deadline).await?
            }
            "AIAgent:ReviewPullRequestsInProduction" => {
                review_pull_requests_in_production(&self.deps, &ctx.deadline).await?
            }
            "AIAgent:VerifyFixesInProduction" => {
                verify_fixes_in_production(&self.deps, &ctx.deadline).await?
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
                health_record::record_health_findings(&self.deps, &ctx.deadline).await?
            }
            "InstanceHealth:WeeklyHealthDigest" => {
                health_record::send_weekly_health_digest(&self.deps, &ctx.deadline).await?
            }
            "SelfHeartbeat:Send" => self_heartbeat(&self.deps, &ctx.deadline).await?,
            "ServerAlerts:TellMasterAdmins" | "ServerAlerts:Standby" => {
                finding_alerts::tell_master_admins_server_alerts(&self.deps, &ctx.deadline).await?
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
                crate::update_check::check_for_updates(&self.deps, &ctx.deadline).await?
            }
            "InstanceCheckIn:CheckIn" => {
                platform_jobs::instance_check_in(&self.deps, &ctx.deadline).await?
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

/// Enqueues an `AIRun` onto the durable `AIInvestigation` `ou_jobs` queue.
async fn enqueue_ai_investigation_job(
    pool: &sqlx::PgPool,
    run_id: Uuid,
    project_id: Uuid,
    run_type: &str,
    now: DateTime<Utc>,
) -> Result<(), String> {
    let queue = PgJobQueue::new(pool.clone());
    let run_str = run_id.to_string();
    let project_str = project_id.to_string();
    let mut enq = EnqueueJob::new(
        AI_INVESTIGATION_QUEUE_NAME,
        json!({
            "jobName": AI_INVESTIGATION_JOB_NAME,
            "runId": run_str,
            "aiRunId": run_str,
            "projectId": project_str,
            "runType": run_type,
            "enqueuedAt": now,
            "data": {
                "runId": run_str,
                "aiRunId": run_str,
                "projectId": project_str,
                "runType": run_type,
                "enqueuedAt": now,
            },
        }),
    );
    enq.idempotency_key = Some(format!("ai-investigation:{run_id}"));
    enq.max_attempts = 1;
    queue
        .enqueue(&enq)
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Times out `AIRun` rows stuck in `'Running'` without a recent heartbeat.
///
/// Matches Node semantics:
/// - `Chat` runs become `'Stale'` and any `'InProgress'` `AIConversationMessage` fails.
/// - `CodeFix` runs are queued again for a later attempt only while they have attempts left
///   and nothing shows they pushed or opened anything; any other becomes `'Error'`
///   ([`code_fix_queue::settle_stale_runs`]).
/// - `Investigation` / `RemediationPlan` runs with `< 3` non-handback attempts are
///   re-queued (`'Queued'`) with `retryAt = now`; exhausted or non-retryable runs
///   (`RemediationExecution`, `SecurityCaseResponse`) become `'Stale'`.
async fn timeout_stuck_ai_runs(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let cutoff = now - ChronoDuration::minutes(AI_RUN_STALE_MINUTES);

    let stale_chat_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"UPDATE "AIRun"
           SET "status" = 'Stale',
               "completedAt" = $1,
               "errorMessage" = 'AI chat run heartbeat went stale.',
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "AIRun"
               WHERE "deletedAt" IS NULL
                 AND "status" = 'Running'
                 AND "runType" = 'Chat'
                 AND COALESCE("lastHeartbeatAt", "startedAt", "createdAt") < $2
               ORDER BY "_id" ASC
               LIMIT $3
           )
           RETURNING "_id""#,
    )
    .bind(now)
    .bind(cutoff)
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    if !stale_chat_ids.is_empty() {
        sqlx::query(
            r#"UPDATE "AIConversationMessage"
               SET "status" = 'Error',
                   "errorMessage" = COALESCE("errorMessage", 'AI chat response stopped responding.'),
                   "updatedAt" = $1
               WHERE "aiRunId" = ANY($2)
                 AND "deletedAt" IS NULL
                 AND "status" = 'InProgress'"#,
        )
        .bind(now)
        .bind(&stale_chat_ids)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
    }

    // A code fix whose Runner went away is tried again by itself only when nothing says it
    // may have pushed or opened anything and it has attempts left; any other fails.
    let code_fix_settled = code_fix_queue::settle_stale_runs(&deps.pool, now, cutoff).await?;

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
                 AND "runType" NOT IN ('Chat', 'CodeFix')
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

    Ok(u64::try_from(stale_chat_ids.len())
        .unwrap_or(0)
        .saturating_add(code_fix_settled)
        .saturating_add(res.rows_affected()))
}

/// Expires stale `'Queued'` investigation/remediation/security-response `AIRun` rows
/// past 30 minutes (`InvestigationQueue.ts`), settles waiting remediation decisions for
/// expired incident/alert investigations, and dispatches due `'Queued'` runs onto the
/// `AIInvestigation` queue (`#14463`).
async fn process_queued_investigations(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let expiry = now - ChronoDuration::minutes(AI_RUN_QUEUE_TTL_MINUTES);

    let expired_rows = sqlx::query(
        r#"UPDATE "AIRun"
           SET "status" = 'Cancelled',
               "codeFixRecommendation" = 'NotRecommended',
               "completedAt" = $1,
               "errorMessage" = 'Expired in the investigation queue after 30 minutes.',
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "AIRun"
               WHERE "deletedAt" IS NULL
                 AND "status" = 'Queued'
                 AND "runType" IN ('Investigation', 'RemediationPlan', 'RemediationExecution', 'SecurityCaseResponse')
                 AND "createdAt" < $2
                 AND ("retryAt" IS NULL OR "retryAt" < $2)
               ORDER BY "createdAt" ASC, "_id" ASC
               LIMIT $3
           )
           RETURNING "_id", "projectId", "triggeredByIncidentId", "triggeredByAlertId""#,
    )
    .bind(now)
    .bind(expiry)
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    let mut handled = u64::try_from(expired_rows.len()).unwrap_or(0);

    // Unblock RCA-first WaitingForInvestigation remediation decisions whose investigation expired.
    for row in &expired_rows {
        let run_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let incident_id: Option<Uuid> = row.try_get("triggeredByIncidentId").map_err(failed)?;
        let alert_id: Option<Uuid> = row.try_get("triggeredByAlertId").map_err(failed)?;
        let entry = json!([{
            "lane": "investigation",
            "reason": "InvestigationExpiredInQueue",
            "aiRunId": run_id,
        }]);
        if let Some(inc_id) = incident_id {
            if let Err(err) = sqlx::query(
                r#"UPDATE "AutoRemediationDecision"
                   SET "stage" = 'Evaluated',
                       "entries" = COALESCE("entries", '[]'::jsonb) || $3::jsonb,
                       "updatedAt" = $4,
                       "version" = "version" + 1
                   WHERE "projectId" = $1
                     AND "incidentId" = $2
                     AND "stage" = 'WaitingForInvestigation'
                     AND "deletedAt" IS NULL"#,
            )
            .bind(project_id)
            .bind(inc_id)
            .bind(&entry)
            .bind(now)
            .execute(&deps.pool)
            .await
            {
                tracing::warn!(
                    %project_id,
                    incident_id = %inc_id,
                    %run_id,
                    error = %err,
                    "Failed to settle WaitingForInvestigation AutoRemediationDecision for expired incident AIRun"
                );
            }
        } else if let Some(al_id) = alert_id {
            if let Err(err) = sqlx::query(
                r#"UPDATE "AutoRemediationDecision"
                   SET "stage" = 'Evaluated',
                       "entries" = COALESCE("entries", '[]'::jsonb) || $3::jsonb,
                       "updatedAt" = $4,
                       "version" = "version" + 1
                   WHERE "projectId" = $1
                     AND "alertId" = $2
                     AND "stage" = 'WaitingForInvestigation'
                     AND "deletedAt" IS NULL"#,
            )
            .bind(project_id)
            .bind(al_id)
            .bind(&entry)
            .bind(now)
            .execute(&deps.pool)
            .await
            {
                tracing::warn!(
                    %project_id,
                    alert_id = %al_id,
                    %run_id,
                    error = %err,
                    "Failed to settle WaitingForInvestigation AutoRemediationDecision for expired alert AIRun"
                );
            }
        }
    }

    if deadline.has_passed() {
        return Ok(handled);
    }

    // Safety-net dispatch: enqueue due Queued runs that have no active ou_jobs entry.
    let _ = PgJobQueue::new(deps.pool.clone()).ensure_schema().await;
    let due_runs = sqlx::query(
        r#"SELECT r."_id", r."projectId", r."runType"
           FROM "AIRun" r
           WHERE r."deletedAt" IS NULL
             AND r."status" = 'Queued'
             AND r."runType" IN ('Investigation', 'RemediationPlan', 'RemediationExecution', 'SecurityCaseResponse')
             AND (r."retryAt" IS NULL OR r."retryAt" <= $1)
             AND NOT EXISTS (
                 SELECT 1
                 FROM "ou_jobs" j
                 WHERE j."queue" = $2
                   AND j."status" IN ('queued', 'running')
                   AND COALESCE(j."payload"->>'runId', j."payload"->>'aiRunId') = r."_id"::text
             )
           ORDER BY r."createdAt" ASC, r."_id" ASC
           LIMIT $3"#,
    )
    .bind(now)
    .bind(AI_INVESTIGATION_QUEUE_NAME)
    .bind(QUEUED_INVESTIGATION_DISPATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    for row in due_runs {
        if deadline.has_passed() {
            break;
        }
        let run_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let run_type: String = row.try_get("runType").map_err(failed)?;
        match enqueue_ai_investigation_job(&deps.pool, run_id, project_id, &run_type, now).await {
            Ok(()) => handled = handled.saturating_add(1),
            Err(err) => {
                tracing::error!(
                    %run_id,
                    %project_id,
                    error = %err,
                    "AIChat:ProcessQueuedInvestigations failed to enqueue AIRun"
                );
            }
        }
    }

    Ok(handled)
}

/// Inserts a new `'Queued'` investigation `AIRun` and dispatches it on `AIInvestigation`.
/// First, `admission` (the project's AI service, where the server set one) answers the cost
/// gates of Node's `InvestigationQueue.enqueue`. If the lane's daily budget is used up, or the
/// project has reached its own daily AI limit, nothing is queued, and a record without a
/// decision says why (`InvestigationEligibility.recordSkipped`).
async fn queue_subject_investigation(
    pool: &sqlx::PgPool,
    admission: Option<&dyn InvestigationAdmission>,
    project_id: Uuid,
    incident_id: Option<Uuid>,
    alert_id: Option<Uuid>,
    monitor_id: Option<Uuid>,
    now: DateTime<Utc>,
) -> Result<bool, HandlerError> {
    let existing: Option<Uuid> = if let Some(inc_id) = incident_id {
        sqlx::query_scalar(
            r#"SELECT "_id" FROM "AIRun"
               WHERE "projectId" = $1
                 AND "triggeredByIncidentId" = $2
                 AND "runType" = 'Investigation'
                 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(project_id)
        .bind(inc_id)
        .fetch_optional(pool)
        .await
        .map_err(failed)?
    } else if let Some(al_id) = alert_id {
        sqlx::query_scalar(
            r#"SELECT "_id" FROM "AIRun"
               WHERE "projectId" = $1
                 AND "triggeredByAlertId" = $2
                 AND "runType" = 'Investigation'
                 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(project_id)
        .bind(al_id)
        .fetch_optional(pool)
        .await
        .map_err(failed)?
    } else {
        return Ok(false);
    };

    if existing.is_some() {
        return Ok(false);
    }

    if let Some(admission) = admission {
        if let Some((code, reason)) = admission
            .queueing_must_skip(project_id, incident_id, alert_id)
            .await
        {
            record_investigation_skipped(pool, incident_id, alert_id, &code, &reason, now).await?;
            return Ok(false);
        }
    }

    let run_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" (
               "_id", "createdAt", "updatedAt", "version", "projectId",
               "runType", "status", "attemptCount", "handedBackCount",
               "triggeredByIncidentId", "triggeredByAlertId", "monitorId"
           )
           VALUES ($1, $2, $2, 1, $3, 'Investigation', 'Queued', 0, 0, $4, $5, $6)"#,
    )
    .bind(run_id)
    .bind(now)
    .bind(project_id)
    .bind(incident_id)
    .bind(alert_id)
    .bind(monitor_id)
    .execute(pool)
    .await
    .map_err(failed)?;

    let _ = PgJobQueue::new(pool.clone()).ensure_schema().await;
    if let Err(err) =
        enqueue_ai_investigation_job(pool, run_id, project_id, "Investigation", now).await
    {
        tracing::error!(
            %run_id,
            %project_id,
            error = %err,
            "Failed to enqueue Investigation AIRun onto AIInvestigation queue"
        );
    }
    Ok(true)
}

/// Records why the incident's or alert's investigation was not queued, as its
/// `aiInvestigationDecision`, unless it already has one (`InvestigationEligibility.recordSkipped`).
async fn record_investigation_skipped(
    pool: &sqlx::PgPool,
    incident_id: Option<Uuid>,
    alert_id: Option<Uuid>,
    code: &str,
    reason: &str,
    now: DateTime<Utc>,
) -> Result<(), HandlerError> {
    let decision = json!({
        "code": code,
        "reason": reason,
        "at": now.to_rfc3339(),
    });
    let (statement, subject_id) = match (incident_id, alert_id) {
        (Some(incident_id), _) => (
            sqlx::query(
                r#"UPDATE "Incident"
                      SET "aiInvestigationDecision" = $2
                    WHERE "_id" = $1
                      AND "aiInvestigationDecision" IS NULL
                      AND "deletedAt" IS NULL"#,
            ),
            incident_id,
        ),
        (None, Some(alert_id)) => (
            sqlx::query(
                r#"UPDATE "Alert"
                      SET "aiInvestigationDecision" = $2
                    WHERE "_id" = $1
                      AND "aiInvestigationDecision" IS NULL
                      AND "deletedAt" IS NULL"#,
            ),
            alert_id,
        ),
        (None, None) => return Ok(()),
    };
    statement
        .bind(subject_id)
        .bind(&decision)
        .execute(pool)
        .await
        .map_err(failed)?;
    Ok(())
}

/// Releases incidents and alerts whose `aiInvestigationWaitUntil` elapsed (`InvestigationRuleWait.ts`):
/// claims each due record via CAS, marks resolved records `resolved_before_investigation`,
/// and queues an `Investigation` `AIRun` for still-open eligible records (`#14463`).
async fn investigate_after_rule_wait(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let mut handled: u64 = 0;

    // 1. Incidents whose rule wait expired, oldest due first (batch 50).
    let due_incidents = sqlx::query(
        r#"SELECT i."_id", i."projectId", i."aiInvestigationWaitUntil",
                  COALESCE(s."isResolvedState", FALSE) AS "isResolved",
                  COALESCE(p."enableAi", TRUE) AS "enableAi",
                  COALESCE(p."enableAutomaticIncidentInvestigation", FALSE) AS "autoInvestigate"
           FROM "Incident" i
           INNER JOIN "Project" p
             ON p."_id" = i."projectId" AND p."deletedAt" IS NULL
           LEFT JOIN "IncidentState" s
             ON s."_id" = i."currentIncidentStateId" AND s."deletedAt" IS NULL
           WHERE i."deletedAt" IS NULL
             AND i."aiInvestigationWaitUntil" IS NOT NULL
             AND i."aiInvestigationWaitUntil" <= $1
           ORDER BY i."aiInvestigationWaitUntil" ASC, i."_id" ASC
           LIMIT $2"#,
    )
    .bind(now)
    .bind(RULE_WAIT_BATCH_SIZE)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    for row in due_incidents {
        if deadline.has_passed() {
            return Ok(handled);
        }
        let inc_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let wait_until: DateTime<Utc> = row.try_get("aiInvestigationWaitUntil").map_err(failed)?;
        let is_resolved: bool = row.try_get("isResolved").map_err(failed)?;
        let enable_ai: bool = row.try_get("enableAi").map_err(failed)?;
        let auto_investigate: bool = row.try_get("autoInvestigate").map_err(failed)?;

        let decision_on_resolve = json!({
            "code": "resolved_before_investigation",
            "at": now.to_rfc3339(),
        });
        let claimed = sqlx::query(
            r#"UPDATE "Incident"
               SET "aiInvestigationWaitUntil" = NULL,
                   "aiInvestigationDecision" = CASE
                       WHEN $4 THEN $5::jsonb
                       ELSE "aiInvestigationDecision"
                   END,
                   "updatedAt" = $3
               WHERE "_id" = $1
                 AND "aiInvestigationWaitUntil" = $2
                 AND "deletedAt" IS NULL"#,
        )
        .bind(inc_id)
        .bind(wait_until)
        .bind(now)
        .bind(is_resolved)
        .bind(&decision_on_resolve)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;

        if claimed.rows_affected() == 0 {
            continue;
        }
        handled = handled.saturating_add(1);

        if !is_resolved && enable_ai && auto_investigate {
            let monitor_id: Option<Uuid> = sqlx::query_scalar(
                r#"SELECT "monitorId" FROM "IncidentMonitor"
                   WHERE "incidentId" = $1
                   LIMIT 1"#,
            )
            .bind(inc_id)
            .fetch_optional(&deps.pool)
            .await
            .ok()
            .flatten();
            let _ = queue_subject_investigation(
                &deps.pool,
                deps.investigation_admission.as_deref(),
                project_id,
                Some(inc_id),
                None,
                monitor_id,
                now,
            )
            .await?;
        }
    }

    // 2. Alerts whose rule wait expired, oldest due first (batch 50).
    let due_alerts = sqlx::query(
        r#"SELECT a."_id", a."projectId", a."monitorId", a."aiInvestigationWaitUntil",
                  COALESCE(s."isResolvedState", FALSE) AS "isResolved",
                  COALESCE(p."enableAi", TRUE) AS "enableAi",
                  COALESCE(p."enableAutomaticAlertInvestigation", FALSE) AS "autoInvestigate"
           FROM "Alert" a
           INNER JOIN "Project" p
             ON p."_id" = a."projectId" AND p."deletedAt" IS NULL
           LEFT JOIN "AlertState" s
             ON s."_id" = a."currentAlertStateId" AND s."deletedAt" IS NULL
           WHERE a."deletedAt" IS NULL
             AND a."aiInvestigationWaitUntil" IS NOT NULL
             AND a."aiInvestigationWaitUntil" <= $1
           ORDER BY a."aiInvestigationWaitUntil" ASC, a."_id" ASC
           LIMIT $2"#,
    )
    .bind(now)
    .bind(RULE_WAIT_BATCH_SIZE)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    for row in due_alerts {
        if deadline.has_passed() {
            return Ok(handled);
        }
        let alert_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let monitor_id: Option<Uuid> = row.try_get("monitorId").map_err(failed)?;
        let wait_until: DateTime<Utc> = row.try_get("aiInvestigationWaitUntil").map_err(failed)?;
        let is_resolved: bool = row.try_get("isResolved").map_err(failed)?;
        let enable_ai: bool = row.try_get("enableAi").map_err(failed)?;
        let auto_investigate: bool = row.try_get("autoInvestigate").map_err(failed)?;

        let decision_on_resolve = json!({
            "code": "resolved_before_investigation",
            "at": now.to_rfc3339(),
        });
        let claimed = sqlx::query(
            r#"UPDATE "Alert"
               SET "aiInvestigationWaitUntil" = NULL,
                   "aiInvestigationDecision" = CASE
                       WHEN $4 THEN $5::jsonb
                       ELSE "aiInvestigationDecision"
                   END,
                   "updatedAt" = $3
               WHERE "_id" = $1
                 AND "aiInvestigationWaitUntil" = $2
                 AND "deletedAt" IS NULL"#,
        )
        .bind(alert_id)
        .bind(wait_until)
        .bind(now)
        .bind(is_resolved)
        .bind(&decision_on_resolve)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;

        if claimed.rows_affected() == 0 {
            continue;
        }
        handled = handled.saturating_add(1);

        if !is_resolved && enable_ai && auto_investigate {
            let _ = queue_subject_investigation(
                &deps.pool,
                deps.investigation_admission.as_deref(),
                project_id,
                None,
                Some(alert_id),
                monitor_id,
                now,
            )
            .await?;
        }
    }

    Ok(handled)
}

/// Catches up open incidents and alerts from the last 24 hours that were skipped due to
/// `project_daily_limit_reached` once a new UTC day starts (`InvestigationLimitCatchUp.ts`).
/// Preserves `Project.aiDailyTokenLimitReachedAt` / `aiDailySpendLimitReachedAt` as the
/// lookback index (matching Node) instead of clearing them (`#14463`).
async fn investigate_after_daily_limit_reset(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let project_lookback = now - ChronoDuration::hours(LIMIT_CATCH_UP_PROJECT_LOOKBACK_HOURS);
    let record_window = now - ChronoDuration::hours(LIMIT_CATCH_UP_WINDOW_HOURS);

    // Projects whose daily limit was reached within the last 48h, BEFORE today's UTC midnight
    // (meaning the limit has reset for today) and has NOT been reached again today.
    let projects = sqlx::query(
        r#"SELECT "_id",
                  COALESCE("enableAutomaticIncidentInvestigation", FALSE) AS "autoInc",
                  COALESCE("enableAutomaticAlertInvestigation", FALSE) AS "autoAlert"
           FROM "Project"
           WHERE "deletedAt" IS NULL
             AND COALESCE("enableAi", TRUE) = TRUE
             AND (
                 ("aiDailyTokenLimitReachedAt" >= $1 AND "aiDailyTokenLimitReachedAt" < date_trunc('day', NOW()))
                 OR ("aiDailySpendLimitReachedAt" >= $1 AND "aiDailySpendLimitReachedAt" < date_trunc('day', NOW()))
             )
             AND ("aiDailyTokenLimitReachedAt" IS NULL OR "aiDailyTokenLimitReachedAt" < date_trunc('day', NOW()))
             AND ("aiDailySpendLimitReachedAt" IS NULL OR "aiDailySpendLimitReachedAt" < date_trunc('day', NOW()))
           ORDER BY "_id" ASC
           LIMIT $2"#,
    )
    .bind(project_lookback)
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    let mut queued: u64 = 0;

    for proj in projects {
        if deadline.has_passed() {
            break;
        }
        let project_id: Uuid = proj.try_get("_id").map_err(failed)?;
        let auto_inc: bool = proj.try_get("autoInc").map_err(failed)?;
        let auto_alert: bool = proj.try_get("autoAlert").map_err(failed)?;

        if auto_inc && !deadline.has_passed() {
            let inc_lane_busy: bool = sqlx::query_scalar(
                r#"SELECT EXISTS(
                       SELECT 1 FROM "AIRun"
                       WHERE "projectId" = $1
                         AND "runType" = 'Investigation'
                         AND "status" = 'Queued'
                         AND "triggeredByIncidentId" IS NOT NULL
                         AND "deletedAt" IS NULL
                   )"#,
            )
            .bind(project_id)
            .fetch_one(&deps.pool)
            .await
            .map_err(failed)?;

            if !inc_lane_busy {
                let incidents = sqlx::query(
                    r#"SELECT i."_id"
                       FROM "Incident" i
                       LEFT JOIN "IncidentState" s
                         ON s."_id" = i."currentIncidentStateId" AND s."deletedAt" IS NULL
                       WHERE i."projectId" = $1
                         AND i."deletedAt" IS NULL
                         AND i."createdAt" >= $2
                         AND COALESCE(s."isResolvedState", FALSE) = FALSE
                         AND i."aiInvestigationDecision" @> '{"code":"project_daily_limit_reached"}'::jsonb
                         AND NOT EXISTS (
                             SELECT 1 FROM "AIRun" r
                             WHERE r."triggeredByIncidentId" = i."_id"
                               AND r."runType" = 'Investigation'
                               AND r."deletedAt" IS NULL
                         )
                       ORDER BY i."createdAt" DESC
                       LIMIT $3"#,
                )
                .bind(project_id)
                .bind(record_window)
                .bind(LIMIT_CATCH_UP_BATCH_SIZE)
                .fetch_all(&deps.pool)
                .await
                .map_err(failed)?;

                for row in incidents {
                    if deadline.has_passed() {
                        break;
                    }
                    let inc_id: Uuid = row.try_get("_id").map_err(failed)?;
                    let cleared = sqlx::query(
                        r#"UPDATE "Incident"
                           SET "aiInvestigationDecision" = NULL,
                               "updatedAt" = $2
                           WHERE "_id" = $1
                             AND "deletedAt" IS NULL
                             AND "aiInvestigationDecision" @> '{"code":"project_daily_limit_reached"}'::jsonb"#,
                    )
                    .bind(inc_id)
                    .bind(now)
                    .execute(&deps.pool)
                    .await
                    .map_err(failed)?;
                    if cleared.rows_affected() > 0 {
                        let monitor_id: Option<Uuid> = sqlx::query_scalar(
                            r#"SELECT "monitorId" FROM "IncidentMonitor" WHERE "incidentId" = $1 LIMIT 1"#,
                        )
                        .bind(inc_id)
                        .fetch_optional(&deps.pool)
                        .await
                        .ok()
                        .flatten();
                        if queue_subject_investigation(
                            &deps.pool,
                            deps.investigation_admission.as_deref(),
                            project_id,
                            Some(inc_id),
                            None,
                            monitor_id,
                            now,
                        )
                        .await?
                        {
                            queued = queued.saturating_add(1);
                        }
                    }
                }
            }
        }

        if auto_alert && !deadline.has_passed() {
            let alert_lane_busy: bool = sqlx::query_scalar(
                r#"SELECT EXISTS(
                       SELECT 1 FROM "AIRun"
                       WHERE "projectId" = $1
                         AND "runType" = 'Investigation'
                         AND "status" = 'Queued'
                         AND "triggeredByAlertId" IS NOT NULL
                         AND "deletedAt" IS NULL
                   )"#,
            )
            .bind(project_id)
            .fetch_one(&deps.pool)
            .await
            .map_err(failed)?;

            if !alert_lane_busy {
                let alerts = sqlx::query(
                    r#"SELECT a."_id", a."monitorId"
                       FROM "Alert" a
                       LEFT JOIN "AlertState" s
                         ON s."_id" = a."currentAlertStateId" AND s."deletedAt" IS NULL
                       WHERE a."projectId" = $1
                         AND a."deletedAt" IS NULL
                         AND a."createdAt" >= $2
                         AND COALESCE(s."isResolvedState", FALSE) = FALSE
                         AND a."aiInvestigationDecision" @> '{"code":"project_daily_limit_reached"}'::jsonb
                         AND NOT EXISTS (
                             SELECT 1 FROM "AIRun" r
                             WHERE r."triggeredByAlertId" = a."_id"
                               AND r."runType" = 'Investigation'
                               AND r."deletedAt" IS NULL
                         )
                       ORDER BY a."createdAt" DESC
                       LIMIT $3"#,
                )
                .bind(project_id)
                .bind(record_window)
                .bind(LIMIT_CATCH_UP_BATCH_SIZE)
                .fetch_all(&deps.pool)
                .await
                .map_err(failed)?;

                for row in alerts {
                    if deadline.has_passed() {
                        break;
                    }
                    let alert_id: Uuid = row.try_get("_id").map_err(failed)?;
                    let monitor_id: Option<Uuid> = row.try_get("monitorId").map_err(failed)?;
                    let cleared = sqlx::query(
                        r#"UPDATE "Alert"
                           SET "aiInvestigationDecision" = NULL,
                               "updatedAt" = $2
                           WHERE "_id" = $1
                             AND "deletedAt" IS NULL
                             AND "aiInvestigationDecision" @> '{"code":"project_daily_limit_reached"}'::jsonb"#,
                    )
                    .bind(alert_id)
                    .bind(now)
                    .execute(&deps.pool)
                    .await
                    .map_err(failed)?;
                    if cleared.rows_affected() > 0
                        && queue_subject_investigation(
                            &deps.pool,
                            deps.investigation_admission.as_deref(),
                            project_id,
                            None,
                            Some(alert_id),
                            monitor_id,
                            now,
                        )
                        .await?
                    {
                        queued = queued.saturating_add(1);
                    }
                }
            }
        }
    }

    Ok(queued)
}

/// Sweeps stale `"KubernetesAiAgent"` and `"ResourceAiAgent"` rows whose `"lastAliveAt"` is
/// older than 5 minutes (or NULL) from `'connected'` to `'disconnected'` (`#14470`, `#14471`).
async fn sweep_stale_bridge_ai_agents(
    pool: &sqlx::PgPool,
    now: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    let cutoff = now - ChronoDuration::minutes(AI_AGENT_BRIDGE_OFFLINE_MINUTES);
    let k8s_res = sqlx::query(
        r#"UPDATE "KubernetesAiAgent"
           SET "connectionStatus" = 'disconnected',
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "KubernetesAiAgent"
               WHERE "deletedAt" IS NULL
                 AND "connectionStatus" = 'connected'
                 AND ("lastAliveAt" IS NULL OR "lastAliveAt" < $2)
               ORDER BY "_id" ASC
               LIMIT $3
           )"#,
    )
    .bind(now)
    .bind(cutoff)
    .bind(BATCH_LIMIT)
    .execute(pool)
    .await
    .map_err(failed)?;

    let res_res = sqlx::query(
        r#"UPDATE "ResourceAiAgent"
           SET "connectionStatus" = 'disconnected',
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "ResourceAiAgent"
               WHERE "deletedAt" IS NULL
                 AND "connectionStatus" = 'connected'
                 AND ("lastAliveAt" IS NULL OR "lastAliveAt" < $2)
               ORDER BY "_id" ASC
               LIMIT $3
           )"#,
    )
    .bind(now)
    .bind(cutoff)
    .bind(BATCH_LIMIT)
    .execute(pool)
    .await
    .map_err(failed)?;

    Ok(k8s_res
        .rows_affected()
        .saturating_add(res_res.rows_affected()))
}

/// Marks `AIAgent` rows offline when `lastAlive` is older than 3 minutes (and back online
/// when fresh), and sweeps stale `KubernetesAiAgent` & `ResourceAiAgent` rows offline.
async fn update_ai_agent_connection_status(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let cutoff = now - ChronoDuration::minutes(AGENT_OFFLINE_MINUTES);
    let offline_res = sqlx::query(
        r#"UPDATE "AIAgent"
           SET "connectionStatus" = 'disconnected',
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "AIAgent"
               WHERE "deletedAt" IS NULL
                 AND ("connectionStatus" IS NULL OR "connectionStatus" <> 'disconnected')
                 AND ("lastAlive" IS NULL OR "lastAlive" <= $2)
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

    let online_res = sqlx::query(
        r#"UPDATE "AIAgent"
           SET "connectionStatus" = 'connected',
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "AIAgent"
               WHERE "deletedAt" IS NULL
                 AND ("connectionStatus" IS NULL OR "connectionStatus" <> 'connected')
                 AND "lastAlive" > $2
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

    let bridge_res = sweep_stale_bridge_ai_agents(&deps.pool, now).await?;

    Ok(offline_res
        .rows_affected()
        .saturating_add(online_res.rows_affected())
        .saturating_add(bridge_res))
}

/// `AIAgent:RevokeMintedRepositoryTokens`: revokes unrevoked `CodeRepositoryMintedToken` rows
/// whose `expiresAt` elapsed or whose linked `AIRun` has ended (`Completed`, `NoFixFound`,
/// `Error`, `Cancelled`, `Stale`, or deleted) (`#14407`).
async fn revoke_minted_repository_tokens(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let res = sqlx::query(
        r#"UPDATE "CodeRepositoryMintedToken"
           SET "revokedAt" = $1,
               "revocationAttemptedAt" = $1,
               "revocationError" = NULL,
               "updatedAt" = $1,
               "version" = "version" + 1
           WHERE "_id" IN (
               SELECT t."_id"
               FROM "CodeRepositoryMintedToken" t
               LEFT JOIN "AIRun" r
                 ON r."_id" = t."aiRunId" AND r."deletedAt" IS NULL
               WHERE t."deletedAt" IS NULL
                 AND t."revokedAt" IS NULL
                 AND (
                     t."expiresAt" <= $1
                     OR (t."aiRunId" IS NOT NULL AND (
                         r."_id" IS NULL
                         OR r."status" IN ('Completed', 'NoFixFound', 'Error', 'Cancelled', 'Stale')
                     ))
                 )
               ORDER BY t."expiresAt" ASC, t."_id" ASC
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

/// `AIAgent:SyncPullRequestStates`: advances due open (`pullRequestState = 'open'`)
/// `AIAgentTaskPullRequest` sync schedules.
async fn sync_pull_request_states(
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

/// `AIAgent:FindPullRequestsToReviewInProduction`: inspects open PRs awaiting review scheduling.
async fn find_pull_requests_to_review_in_production(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)
           FROM "AIAgentTaskPullRequest"
           WHERE "deletedAt" IS NULL
             AND "pullRequestState" = 'open'
             AND ("nextSyncAt" IS NULL OR "nextSyncAt" <= $1)"#,
    )
    .bind(now)
    .fetch_one(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(u64::try_from(count.max(0)).unwrap_or(0))
}

/// `AIAgent:ReportGitHubRunOutcomes`: checks terminal runs linked to open PRs needing outcome sync.
async fn report_github_run_outcomes(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)
           FROM "AIAgentTaskPullRequest" pr
           INNER JOIN "AIRun" r ON r."_id" = pr."aiRunId" AND r."deletedAt" IS NULL
           WHERE pr."deletedAt" IS NULL
             AND pr."pullRequestState" = 'open'
             AND r."status" IN ('Completed', 'NoFixFound', 'Error', 'Cancelled', 'Stale')"#,
    )
    .fetch_one(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(u64::try_from(count.max(0)).unwrap_or(0))
}

/// `AIAgent:ReviewPullRequestsInProduction`: inspects due server-side production-review runs.
async fn review_pull_requests_in_production(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)
           FROM "AIRun"
           WHERE "deletedAt" IS NULL
             AND "runType" = 'CodeFix'
             AND "codeFixTaskType" = 'GitHubPullRequestProductionReview'
             AND "status" = 'Queued'
             AND ("nextAttemptAt" IS NULL OR "nextAttemptAt" <= $1)"#,
    )
    .bind(now)
    .fetch_one(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(u64::try_from(count.max(0)).unwrap_or(0))
}

/// `AIAgent:VerifyFixesInProduction`: inspects merged PRs whose `productionStatus` is
/// `'AwaitingDeploy'` or `'Watching'`.
async fn verify_fixes_in_production(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)
           FROM "AIAgentTaskPullRequest"
           WHERE "deletedAt" IS NULL
             AND "pullRequestState" = 'merged'
             AND "productionStatus" IN ('AwaitingDeploy', 'Watching')"#,
    )
    .fetch_one(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(u64::try_from(count.max(0)).unwrap_or(0))
}

fn command_plan_has_executed_commands(plan: Option<&Value>) -> bool {
    let Some(plan) = plan else {
        return false;
    };
    if plan
        .get("executionStatus")
        .and_then(Value::as_str)
        .is_some_and(|s| matches!(s, "Running" | "Completed" | "Failed"))
    {
        return true;
    }
    plan.get("commands")
        .and_then(Value::as_array)
        .is_some_and(|cmds| {
            cmds.iter().any(|c| {
                c.get("status")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !matches!(s, "Pending" | "Proposed" | ""))
                    || c.get("runnerJobId")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.is_empty())
                    || c.get("executedAt").and_then(Value::as_str).is_some()
            })
        })
}

fn mcp_plan_has_sent_calls(plan: Option<&Value>) -> bool {
    let Some(plan) = plan else {
        return false;
    };
    let calls = plan
        .get("calls")
        .or_else(|| plan.get("toolCalls"))
        .and_then(Value::as_array);
    calls.is_some_and(|arr| {
        arr.iter().any(|c| {
            c.get("status").and_then(Value::as_str).is_some_and(|s| {
                matches!(s, "Sent" | "Running" | "Succeeded" | "Completed" | "Failed")
            }) || c.get("calledAt").and_then(Value::as_str).is_some()
                || c.get("completedAt").and_then(Value::as_str).is_some()
        })
    })
}

/// Settles stranded `AutoRemediationSuggestion` rows stuck in `'Planning'`:
/// - `CommandPlan` with already-executed commands or `McpToolCalls` with already-sent calls
///   are settled to `'AutoExecuted'` with a pending verification window (never discarded).
/// - All other stranded `'Planning'` rows are moved to `'NoneApplicable'`
///   (matching Node's `RemediationPlanRunner.settleStrandedPlanningSuggestions`).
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

    let stranded = sqlx::query(
        r#"SELECT s."_id", s."suggestionType", s."commandPlan", s."mcpToolCallPlan",
                  s."verificationWindowMinutes"
           FROM "AutoRemediationSuggestion" s
           LEFT JOIN "AIRun" r
             ON r."_id" = s."aiRunId" AND r."deletedAt" IS NULL
           WHERE s."deletedAt" IS NULL
             AND s."status" = 'Planning'
             AND (
                 (s."aiRunId" IS NULL AND s."createdAt" < $1)
                 OR (s."aiRunId" IS NOT NULL AND r."_id" IS NULL AND s."updatedAt" < $1)
                 OR r."status" IN ('Error', 'Cancelled', 'Stale', 'NoFixFound')
                 OR (r."status" = 'Completed' AND r."completedAt" IS NOT NULL AND r."completedAt" < $1)
                 OR (s."updatedAt" < $2 AND (r."status" IS NULL OR r."status" NOT IN ('Queued', 'Running', 'WaitingForApproval')))
             )
           ORDER BY s."_id" ASC
           LIMIT $3"#,
    )
    .bind(grace_cutoff)
    .bind(stale_cutoff)
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    let mut settled: u64 = 0;
    for row in stranded {
        if deadline.has_passed() {
            break;
        }
        let id: Uuid = row.try_get("_id").map_err(failed)?;
        let suggestion_type: Option<String> = row.try_get("suggestionType").map_err(failed)?;
        let command_plan: Option<Value> = row.try_get("commandPlan").map_err(failed)?;
        let mcp_plan: Option<Value> = row.try_get("mcpToolCallPlan").map_err(failed)?;
        let window_mins: Option<i32> = row.try_get("verificationWindowMinutes").map_err(failed)?;

        let interrupted_execution = match suggestion_type.as_deref() {
            Some("CommandPlan") => command_plan_has_executed_commands(command_plan.as_ref()),
            Some("McpToolCalls") => mcp_plan_has_sent_calls(mcp_plan.as_ref()),
            _ => false,
        };

        let res = if interrupted_execution {
            let mins = window_mins
                .map(i64::from)
                .unwrap_or(DEFAULT_VERIFICATION_WINDOW_MINUTES)
                .max(1);
            let verify_deadline = now + ChronoDuration::minutes(mins);
            sqlx::query(
                r#"UPDATE "AutoRemediationSuggestion"
                   SET "status" = 'AutoExecuted',
                       "verificationStatus" = 'Pending',
                       "verificationDeadlineAt" = COALESCE("verificationDeadlineAt", $2),
                       "rationaleMarkdown" = COALESCE(
                           "rationaleMarkdown",
                           'Auto-remediation was interrupted after executing actions; verification is pending.'
                       ),
                       "updatedAt" = $1,
                       "version" = "version" + 1
                   WHERE "_id" = $3
                     AND "status" = 'Planning'
                     AND "deletedAt" IS NULL"#,
            )
            .bind(now)
            .bind(verify_deadline)
            .bind(id)
            .execute(&deps.pool)
            .await
            .map_err(failed)?
        } else {
            sqlx::query(
                r#"UPDATE "AutoRemediationSuggestion"
                   SET "status" = 'NoneApplicable',
                       "rationaleMarkdown" = COALESCE(
                           "rationaleMarkdown",
                           'Auto-remediation planning did not finish before timing out.'
                       ),
                       "updatedAt" = $1,
                       "version" = "version" + 1
                   WHERE "_id" = $2
                     AND "status" = 'Planning'
                     AND "deletedAt" IS NULL"#,
            )
            .bind(now)
            .bind(id)
            .execute(&deps.pool)
            .await
            .map_err(failed)?
        };
        settled = settled.saturating_add(res.rows_affected());
    }

    Ok(settled)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RemediationVerificationVerdict {
    status: &'static str,
    note: String,
    should_auto_resolve: bool,
}

fn command_plan_holds_until_deadline(plan: Option<&Value>) -> bool {
    let Some(plan) = plan else {
        return false;
    };
    plan.get("commands")
        .and_then(Value::as_array)
        .is_some_and(|cmds| {
            cmds.iter().any(|c| {
                let gitops = c.get("gitOps");
                gitops
                    .and_then(|g| g.get("reconcilesOnItsOwn"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                    && gitops
                        .and_then(|g| g.get("putsBack"))
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
            })
        })
}

fn command_plan_was_put_back(plan: Option<&Value>) -> bool {
    let Some(plan) = plan else {
        return false;
    };
    plan.get("commands")
        .and_then(Value::as_array)
        .is_some_and(|cmds| {
            cmds.iter().any(|c| {
                c.get("gitOps")
                    .and_then(|g| g.get("wasPutBack"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
            })
        })
}

#[allow(clippy::too_many_arguments)]
async fn post_remediation_verification_feed(
    pool: &sqlx::PgPool,
    project_id: Uuid,
    incident_id: Option<Uuid>,
    alert_id: Option<Uuid>,
    ai_run_id: Option<Uuid>,
    verdict_status: &str,
    note: &str,
    now: DateTime<Utc>,
) {
    let color = if verdict_status == "Verified" {
        "#10b981"
    } else {
        "#ef4444"
    };
    let md = format!("**Auto-remediation verification ({verdict_status})**: {note}");
    if let Some(inc_id) = incident_id {
        if let Err(err) = sqlx::query(
            r#"INSERT INTO "IncidentFeed" (
                   "_id", "createdAt", "updatedAt", "version", "projectId", "incidentId",
                   "feedInfoInMarkdown", "incidentFeedEventType", "displayColor",
                   "postedAt", "aiRunId"
               )
               VALUES ($1, $2, $2, 1, $3, $4, $5, 'AutoRemediationVerification', $6, $2, $7)"#,
        )
        .bind(Uuid::new_v4())
        .bind(now)
        .bind(project_id)
        .bind(inc_id)
        .bind(&md)
        .bind(color)
        .bind(ai_run_id)
        .execute(pool)
        .await
        {
            tracing::warn!(
                %project_id,
                incident_id = %inc_id,
                error = %err,
                "Failed to write AutoRemediationVerification entry to IncidentFeed"
            );
        }
    } else if let Some(al_id) = alert_id {
        if let Err(err) = sqlx::query(
            r#"INSERT INTO "AlertFeed" (
                   "_id", "createdAt", "updatedAt", "version", "projectId", "alertId",
                   "feedInfoInMarkdown", "alertFeedEventType", "displayColor",
                   "postedAt", "aiRunId"
               )
               VALUES ($1, $2, $2, 1, $3, $4, $5, 'AutoRemediationVerification', $6, $2, $7)"#,
        )
        .bind(Uuid::new_v4())
        .bind(now)
        .bind(project_id)
        .bind(al_id)
        .bind(&md)
        .bind(color)
        .bind(ai_run_id)
        .execute(pool)
        .await
        {
            tracing::warn!(
                %project_id,
                alert_id = %al_id,
                error = %err,
                "Failed to write AutoRemediationVerification entry to AlertFeed"
            );
        }
    }
}

async fn system_resolve_remediated_subject(
    pool: &sqlx::PgPool,
    project_id: Uuid,
    incident_id: Option<Uuid>,
    alert_id: Option<Uuid>,
    note: &str,
    now: DateTime<Utc>,
) -> Result<(), HandlerError> {
    if let Some(inc_id) = incident_id {
        let resolved_state_id: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "IncidentState"
               WHERE "projectId" = $1
                 AND "isResolvedState" = TRUE
                 AND "deletedAt" IS NULL
               ORDER BY "order" ASC
               LIMIT 1"#,
        )
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .map_err(failed)?;
        if let Some(state_id) = resolved_state_id {
            sqlx::query(
                r#"UPDATE "IncidentStateTimeline"
                   SET "endsAt" = $2, "updatedAt" = $2
                   WHERE "incidentId" = $1 AND "endsAt" IS NULL AND "deletedAt" IS NULL"#,
            )
            .bind(inc_id)
            .bind(now)
            .execute(pool)
            .await
            .map_err(failed)?;
            sqlx::query(
                r#"INSERT INTO "IncidentStateTimeline" (
                       "_id", "createdAt", "updatedAt", "version", "projectId", "incidentId",
                       "incidentStateId", "rootCause", "startsAt",
                       "shouldStatusPageSubscribersBeNotified", "isOwnerNotified",
                       "subscriberNotificationStatus"
                   )
                   VALUES ($1, $2, $2, 1, $3, $4, $5, $6, $2, TRUE, FALSE, 'Pending')"#,
            )
            .bind(Uuid::new_v4())
            .bind(now)
            .bind(project_id)
            .bind(inc_id)
            .bind(state_id)
            .bind(note)
            .execute(pool)
            .await
            .map_err(failed)?;
            sqlx::query(
                r#"UPDATE "Incident"
                   SET "currentIncidentStateId" = $2,
                       "updatedAt" = $3,
                       "version" = "version" + 1
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(inc_id)
            .bind(state_id)
            .bind(now)
            .execute(pool)
            .await
            .map_err(failed)?;
        }
    } else if let Some(al_id) = alert_id {
        let resolved_state_id: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "AlertState"
               WHERE "projectId" = $1
                 AND "isResolvedState" = TRUE
                 AND "deletedAt" IS NULL
               ORDER BY "order" ASC
               LIMIT 1"#,
        )
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .map_err(failed)?;
        if let Some(state_id) = resolved_state_id {
            sqlx::query(
                r#"UPDATE "AlertStateTimeline"
                   SET "endsAt" = $2, "updatedAt" = $2
                   WHERE "alertId" = $1 AND "endsAt" IS NULL AND "deletedAt" IS NULL"#,
            )
            .bind(al_id)
            .bind(now)
            .execute(pool)
            .await
            .map_err(failed)?;
            sqlx::query(
                r#"INSERT INTO "AlertStateTimeline" (
                       "_id", "createdAt", "updatedAt", "version", "projectId", "alertId",
                       "alertStateId", "rootCause", "startsAt", "isOwnerNotified"
                   )
                   VALUES ($1, $2, $2, 1, $3, $4, $5, $6, $2, FALSE)"#,
            )
            .bind(Uuid::new_v4())
            .bind(now)
            .bind(project_id)
            .bind(al_id)
            .bind(state_id)
            .bind(note)
            .execute(pool)
            .await
            .map_err(failed)?;
            sqlx::query(
                r#"UPDATE "Alert"
                   SET "currentAlertStateId" = $2,
                       "updatedAt" = $3,
                       "version" = "version" + 1
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(al_id)
            .bind(state_id)
            .bind(now)
            .execute(pool)
            .await
            .map_err(failed)?;
        }
    }
    Ok(())
}

/// Evaluates pending `AutoRemediationSuggestion` verifications (`RemediationVerifier.ts`, `#14463` #7):
/// - Restricts to `status IN ('Approved', 'AutoExecuted')` and `verificationStatus = 'Pending'`.
/// - Checks execution status (RunbookExecution / CommandPlan / McpToolCalls) — fails immediately
///   if execution failed/cancelled or overran deadline; skips if missing/empty.
/// - Verifies recovery via subject resolved state or ALL linked monitors being operational
///   (honoring GitOps `reconcilesOnItsOwn && putsBack` deadline hold).
/// - Fails when monitors remain unhealthy at deadline; skips when there is nothing to verify
///   at deadline. NEVER blindly marks `'Verified'` without a check.
async fn verify_remediations(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let pending_rows = sqlx::query(
        r#"SELECT "_id", "projectId", "incidentId", "alertId", "aiRunId",
                  "suggestionType", "runbookExecutionId", "commandPlan", "mcpToolCallPlan",
                  "verificationDeadlineAt", "verificationWindowMinutes",
                  COALESCE("autoResolveOnRecovery", FALSE) AS "autoResolveOnRecovery"
           FROM "AutoRemediationSuggestion"
           WHERE "deletedAt" IS NULL
             AND "verificationStatus" = 'Pending'
             AND "status" IN ('Approved', 'AutoExecuted')
           ORDER BY "verificationDeadlineAt" ASC NULLS LAST, "_id" ASC
           LIMIT $1"#,
    )
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    let mut settled: u64 = 0;

    for row in pending_rows {
        if deadline.has_passed() {
            break;
        }
        let id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let incident_id: Option<Uuid> = row.try_get("incidentId").map_err(failed)?;
        let alert_id: Option<Uuid> = row.try_get("alertId").map_err(failed)?;
        let ai_run_id: Option<Uuid> = row.try_get("aiRunId").map_err(failed)?;
        let suggestion_type: String = row
            .try_get::<Option<String>, _>("suggestionType")
            .map_err(failed)?
            .unwrap_or_else(|| "Runbook".to_string());
        let runbook_execution_id: Option<Uuid> =
            row.try_get("runbookExecutionId").map_err(failed)?;
        let command_plan: Option<Value> = row.try_get("commandPlan").map_err(failed)?;
        let mcp_plan: Option<Value> = row.try_get("mcpToolCallPlan").map_err(failed)?;
        let verify_deadline: Option<DateTime<Utc>> =
            row.try_get("verificationDeadlineAt").map_err(failed)?;
        let auto_resolve: bool = row.try_get("autoResolveOnRecovery").map_err(failed)?;
        let deadline_passed = verify_deadline.is_some_and(|d| d <= now);

        // 1. Check execution outcome by suggestionType.
        let mut holds_until_deadline = false;
        let exec_verdict: Option<RemediationVerificationVerdict> = match suggestion_type.as_str() {
            "Runbook" => match runbook_execution_id {
                None => Some(RemediationVerificationVerdict {
                    status: "Skipped",
                    note: "Verification skipped: no runbook execution is attached to this remediation."
                        .to_string(),
                    should_auto_resolve: false,
                }),
                Some(exec_id) => {
                    let exec_status: Option<String> = sqlx::query_scalar(
                        r#"SELECT "status" FROM "RunbookExecution"
                           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                    )
                    .bind(exec_id)
                    .fetch_optional(&deps.pool)
                    .await
                    .map_err(failed)?;
                    match exec_status.as_deref() {
                        None => Some(RemediationVerificationVerdict {
                            status: "Skipped",
                            note: "Verification skipped: runbook execution was not found."
                                .to_string(),
                            should_auto_resolve: false,
                        }),
                        Some("Failed" | "Cancelled") => Some(RemediationVerificationVerdict {
                            status: "Failed",
                            note: format!(
                                "Verification failed: runbook execution ended with status {}.",
                                exec_status.as_deref().unwrap_or("Failed")
                            ),
                            should_auto_resolve: false,
                        }),
                        Some("Completed") => None, // proceed to recovery checks
                        Some(other) => {
                            if deadline_passed {
                                Some(RemediationVerificationVerdict {
                                    status: "Failed",
                                    note: format!(
                                        "Verification failed: runbook execution was still {other} when the verification deadline elapsed."
                                    ),
                                    should_auto_resolve: false,
                                })
                            } else {
                                continue; // still running within window
                            }
                        }
                    }
                }
            },
            "CommandPlan" => match command_plan.as_ref() {
                None => Some(RemediationVerificationVerdict {
                    status: "Skipped",
                    note: "Verification skipped: command plan is missing.".to_string(),
                    should_auto_resolve: false,
                }),
                Some(plan) => {
                    holds_until_deadline = command_plan_holds_until_deadline(Some(plan));
                    let exec_status = plan
                        .get("executionStatus")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let any_cmd_failed = plan
                        .get("commands")
                        .and_then(Value::as_array)
                        .is_some_and(|cmds| {
                            cmds.iter().any(|c| {
                                c.get("status")
                                    .and_then(Value::as_str)
                                    .is_some_and(|s| matches!(s, "Failed" | "TimedOut" | "Cancelled"))
                            })
                        });
                    if exec_status == "Failed" || any_cmd_failed {
                        Some(RemediationVerificationVerdict {
                            status: "Failed",
                            note: "Verification failed: one or more remediation commands failed."
                                .to_string(),
                            should_auto_resolve: false,
                        })
                    } else if exec_status == "Completed" {
                        if deadline_passed && command_plan_was_put_back(Some(plan)) {
                            Some(RemediationVerificationVerdict {
                                status: "Failed",
                                note: "Verification failed: GitOps reconciler reverted the remediation change."
                                    .to_string(),
                                should_auto_resolve: false,
                            })
                        } else {
                            None // proceed to recovery checks
                        }
                    } else if deadline_passed {
                        Some(RemediationVerificationVerdict {
                            status: "Failed",
                            note: "Verification failed: command plan did not finish before the verification deadline."
                                .to_string(),
                            should_auto_resolve: false,
                        })
                    } else {
                        continue; // wait inside window
                    }
                }
            },
            "McpToolCalls" => {
                let calls = mcp_plan
                    .as_ref()
                    .and_then(|p| p.get("calls").or_else(|| p.get("toolCalls")))
                    .and_then(Value::as_array);
                let Some(calls) = calls.filter(|c| !c.is_empty()) else {
                    let v = RemediationVerificationVerdict {
                        status: "Skipped",
                        note: "Verification skipped: MCP tool call plan is empty.".to_string(),
                        should_auto_resolve: false,
                    };
                    if settle_verification_verdict(
                        &deps.pool,
                        id,
                        project_id,
                        incident_id,
                        alert_id,
                        ai_run_id,
                        &v,
                        now,
                    )
                    .await?
                    {
                        settled = settled.saturating_add(1);
                    }
                    continue;
                };
                let any_failed = calls.iter().any(|c| {
                    c.get("status")
                        .and_then(Value::as_str)
                        .is_some_and(|s| matches!(s, "Failed" | "Error"))
                });
                let any_in_flight = calls.iter().any(|c| {
                    c.get("status")
                        .and_then(Value::as_str)
                        .is_some_and(|s| matches!(s, "Pending" | "Proposed" | "Running" | "Sent"))
                });
                let sent_count = calls
                    .iter()
                    .filter(|c| {
                        c.get("status").and_then(Value::as_str).is_some_and(|s| {
                            matches!(s, "Succeeded" | "Completed" | "Failed" | "Error" | "Sent")
                        })
                    })
                    .count();
                if any_failed {
                    Some(RemediationVerificationVerdict {
                        status: "Failed",
                        note: "Verification failed: an MCP remediation tool call failed."
                            .to_string(),
                        should_auto_resolve: false,
                    })
                } else if any_in_flight {
                    if deadline_passed {
                        Some(RemediationVerificationVerdict {
                            status: "Failed",
                            note: "Verification failed: MCP tool calls did not finish before the verification deadline."
                                .to_string(),
                            should_auto_resolve: false,
                        })
                    } else {
                        continue;
                    }
                } else if sent_count == 0 {
                    Some(RemediationVerificationVerdict {
                        status: "Skipped",
                        note: "Verification skipped: no MCP tool calls were sent.".to_string(),
                        should_auto_resolve: false,
                    })
                } else {
                    None
                }
            }
            _ => Some(RemediationVerificationVerdict {
                status: "Skipped",
                note: format!("Verification skipped: unsupported suggestion type {suggestion_type}."),
                should_auto_resolve: false,
            }),
        };

        let verdict = if let Some(v) = exec_verdict {
            v
        } else {
            // 2. Check if subject is already resolved.
            let subject_resolved = if let Some(inc_id) = incident_id {
                sqlx::query_scalar::<_, bool>(
                    r#"SELECT COALESCE(s."isResolvedState", FALSE)
                       FROM "Incident" i
                       LEFT JOIN "IncidentState" s
                         ON s."_id" = i."currentIncidentStateId" AND s."deletedAt" IS NULL
                       WHERE i."_id" = $1 AND i."deletedAt" IS NULL"#,
                )
                .bind(inc_id)
                .fetch_optional(&deps.pool)
                .await
                .map_err(failed)?
                .unwrap_or(false)
            } else if let Some(al_id) = alert_id {
                sqlx::query_scalar::<_, bool>(
                    r#"SELECT COALESCE(s."isResolvedState", FALSE)
                       FROM "Alert" a
                       LEFT JOIN "AlertState" s
                         ON s."_id" = a."currentAlertStateId" AND s."deletedAt" IS NULL
                       WHERE a."_id" = $1 AND a."deletedAt" IS NULL"#,
                )
                .bind(al_id)
                .fetch_optional(&deps.pool)
                .await
                .map_err(failed)?
                .unwrap_or(false)
            } else {
                false
            };

            if subject_resolved {
                RemediationVerificationVerdict {
                    status: "Verified",
                    note: "Verified: the incident or alert has been resolved.".to_string(),
                    should_auto_resolve: false,
                }
            } else {
                // 3. Check linked monitors operational state.
                let monitor_states: Vec<bool> = if let Some(inc_id) = incident_id {
                    sqlx::query_scalar(
                        r#"SELECT COALESCE(ms."isOperationalState", FALSE)
                           FROM "IncidentMonitor" im
                           INNER JOIN "Monitor" m
                             ON m."_id" = im."monitorId" AND m."deletedAt" IS NULL
                           LEFT JOIN "MonitorStatus" ms
                             ON ms."_id" = m."currentMonitorStatusId" AND ms."deletedAt" IS NULL
                           WHERE im."incidentId" = $1"#,
                    )
                    .bind(inc_id)
                    .fetch_all(&deps.pool)
                    .await
                    .map_err(failed)?
                } else if let Some(al_id) = alert_id {
                    sqlx::query_scalar(
                        r#"SELECT COALESCE(ms."isOperationalState", FALSE)
                           FROM "Alert" a
                           INNER JOIN "Monitor" m
                             ON m."_id" = a."monitorId" AND m."deletedAt" IS NULL
                           LEFT JOIN "MonitorStatus" ms
                             ON ms."_id" = m."currentMonitorStatusId" AND ms."deletedAt" IS NULL
                           WHERE a."_id" = $1 AND a."deletedAt" IS NULL AND a."monitorId" IS NOT NULL"#,
                    )
                    .bind(al_id)
                    .fetch_all(&deps.pool)
                    .await
                    .map_err(failed)?
                } else {
                    Vec::new()
                };

                if monitor_states.is_empty() {
                    if !deadline_passed {
                        continue; // Wait until deadline in case subject resolves.
                    }
                    RemediationVerificationVerdict {
                        status: "Skipped",
                        note: "Verification skipped: no linked monitors or recovery signal were available to confirm the fix."
                            .to_string(),
                        should_auto_resolve: false,
                    }
                } else if monitor_states.iter().all(|&op| op) {
                    if holds_until_deadline && !deadline_passed {
                        continue; // Hold until deadline to catch GitOps reversion.
                    }
                    RemediationVerificationVerdict {
                        status: "Verified",
                        note: "Verified: all affected monitors are operational.".to_string(),
                        should_auto_resolve: auto_resolve,
                    }
                } else if deadline_passed {
                    RemediationVerificationVerdict {
                        status: "Failed",
                        note: "Verification failed: affected monitors are still unhealthy after the verification window."
                            .to_string(),
                        should_auto_resolve: false,
                    }
                } else {
                    continue; // Still unhealthy inside window; keep checking.
                }
            }
        };

        if settle_verification_verdict(
            &deps.pool,
            id,
            project_id,
            incident_id,
            alert_id,
            ai_run_id,
            &verdict,
            now,
        )
        .await?
        {
            settled = settled.saturating_add(1);
        }
    }

    Ok(settled)
}

#[allow(clippy::too_many_arguments)]
async fn settle_verification_verdict(
    pool: &sqlx::PgPool,
    suggestion_id: Uuid,
    project_id: Uuid,
    incident_id: Option<Uuid>,
    alert_id: Option<Uuid>,
    ai_run_id: Option<Uuid>,
    verdict: &RemediationVerificationVerdict,
    now: DateTime<Utc>,
) -> Result<bool, HandlerError> {
    let clipped_note: String = verdict.note.chars().take(500).collect();
    let res = sqlx::query(
        r#"UPDATE "AutoRemediationSuggestion"
           SET "verificationStatus" = $2,
               "verificationCompletedAt" = $3,
               "verificationNote" = $4,
               "updatedAt" = $3,
               "version" = "version" + 1
           WHERE "_id" = $1
             AND "verificationStatus" = 'Pending'
             AND "deletedAt" IS NULL"#,
    )
    .bind(suggestion_id)
    .bind(verdict.status)
    .bind(now)
    .bind(&clipped_note)
    .execute(pool)
    .await
    .map_err(failed)?;

    if res.rows_affected() == 0 {
        return Ok(false);
    }

    if verdict.status != "Skipped" {
        post_remediation_verification_feed(
            pool,
            project_id,
            incident_id,
            alert_id,
            ai_run_id,
            verdict.status,
            &clipped_note,
            now,
        )
        .await;
    }

    if verdict.status == "Verified" && verdict.should_auto_resolve {
        system_resolve_remediated_subject(
            pool,
            project_id,
            incident_id,
            alert_id,
            &clipped_note,
            now,
        )
        .await?;
    }

    Ok(true)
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
            r#""deletedAt" IS NOT NULL AND "deletedAt" < $1"#,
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
            r#""AIConversation"."createdAt" < $1 AND "AIConversation"."updatedAt" < $1 AND NOT EXISTS (SELECT 1 FROM "AIRun" "turn" WHERE "turn"."conversationId" = "AIConversation"."_id")"#,
            cutoff,
        )
        .await;
        deleted = deleted.saturating_add(n1).saturating_add(n2);
    }

    // Monitor status history retention applies on EVERY installation (Cloud + self-hosted).
    // CRITICAL (#14397): `MonitorStatusTimeline` MUST filter on ended rows (`endsAt IS NOT NULL
    // AND endsAt < $1`), never `createdAt`, AND keep the monitor's latest live row plus at least
    // `MONITOR_STATUS_KEPT_HISTORY_DAYS` (90 days) of history (`StateTimelineRowsKept.ts`).
    if configured.monitor_status_history_days > 0 && !deadline.has_passed() {
        let retention_days = configured
            .monitor_status_history_days
            .max(MONITOR_STATUS_KEPT_HISTORY_DAYS);
        let cutoff = now - ChronoDuration::days(retention_days);
        const MONITOR_STATUS_TIMELINE_PURGE_WHERE: &str = r#""MonitorStatusTimeline"."endsAt" IS NOT NULL
            AND "MonitorStatusTimeline"."endsAt" < $1
            AND (
                "MonitorStatusTimeline"."deletedAt" IS NOT NULL
                OR (
                    "MonitorStatusTimeline"."startsAt" IS NOT NULL
                    AND EXISTS (
                        SELECT 1
                        FROM "MonitorStatusTimeline" "later"
                        WHERE "later"."monitorId" = "MonitorStatusTimeline"."monitorId"
                          AND "later"."deletedAt" IS NULL
                          AND "later"."_id" <> "MonitorStatusTimeline"."_id"
                          AND (
                              "later"."startsAt",
                              COALESCE("later"."endsAt", 'infinity'::timestamptz),
                              "later"."_id"
                          ) > (
                              "MonitorStatusTimeline"."startsAt",
                              "MonitorStatusTimeline"."endsAt",
                              "MonitorStatusTimeline"."_id"
                          )
                    )
                )
            )"#;
        let n1 = purge_table_logged(
            &deps.pool,
            deadline,
            report,
            "MonitorStatusTimeline",
            MONITOR_STATUS_TIMELINE_PURGE_WHERE,
            cutoff,
        )
        .await;
        deleted = deleted.saturating_add(n1);
    }

    // MonitorFeed: on Cloud cap at min(3 years, configured), on self-hosted honor configured (> 0).
    let monitor_feed_days = if deps.billing_enabled {
        if configured.monitor_status_history_days > 0 {
            configured
                .monitor_status_history_days
                .min(CLOUD_MONITOR_FEED_RETENTION_DAYS)
        } else {
            CLOUD_MONITOR_FEED_RETENTION_DAYS
        }
    } else {
        configured.monitor_status_history_days
    };
    if monitor_feed_days > 0 && !deadline.has_passed() {
        let cutoff = now - ChronoDuration::days(monitor_feed_days);
        let n2 = purge_table_logged(
            &deps.pool,
            deadline,
            report,
            "MonitorFeed",
            r#""createdAt" < $1"#,
            cutoff,
        )
        .await;
        deleted = deleted.saturating_add(n2);
    }

    // Every-install fixed-window retention & expiration purges (#13881, #14406).
    let server_email_log_days = if deps.billing_enabled {
        CLOUD_SERVER_EMAIL_LOG_RETENTION_DAYS
    } else {
        SELF_HOSTED_SERVER_EMAIL_LOG_RETENTION_DAYS
    };
    let source_map_days = source_map_retention_days(deps);
    let fixed_purges: [(&str, &str, i64); 33] = [
        (
            "MonitorTest",
            r#""createdAt" < $1"#,
            MONITOR_TEST_RETENTION_DAYS,
        ),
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

    if deps.billing_enabled && !deadline.has_passed() {
        let cloud_purges: [(&str, &str, i64); 3] = [
            (
                "ShortLink",
                r#""createdAt" < $1"#,
                CLOUD_SHORT_LINK_RETENTION_DAYS,
            ),
            (
                "WorkspaceLiveMessage",
                r#""createdAt" < $1"#,
                CLOUD_WORKSPACE_LIVE_MESSAGE_RETENTION_DAYS,
            ),
            (
                "DataSecurityAiDecision",
                r#""createdAt" < $1"#,
                CLOUD_DATA_SECURITY_AI_DECISION_RETENTION_DAYS,
            ),
        ];
        for (table_name, where_sql, days) in cloud_purges {
            if deadline.has_passed() {
                break;
            }
            let cutoff = now - ChronoDuration::days(days);
            let n = purge_table_logged(&deps.pool, deadline, report, table_name, where_sql, cutoff)
                .await;
            deleted = deleted.saturating_add(n);
        }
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
    let Some(secret) = deps.env.encryption_secret() else {
        tracing::warn!("PresentedKeys:ProtectAtRest skipped because ENCRYPTION_SECRET is not set");
        return Ok(0);
    };
    let previous_secret = deps.env.previous_encryption_secret();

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
        if let Err(mark_err) = sqlx::query(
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
        .await
        {
            tracing::error!(
                execution_id = %exec_id,
                error = %mark_err,
                "Failed to mark unqueued RunbookExecution as Failed"
            );
        }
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
                if let Err(err) = sqlx::query(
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
                .await
                {
                    tracing::warn!(
                        %runbook_id,
                        error = %err,
                        "Failed to stamp scheduleQueuedRunAt for overlapping RunAfter runbook"
                    );
                }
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
                if let Err(rb_err) = sqlx::query(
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
                .await
                {
                    tracing::error!(
                        %runbook_id,
                        error = %rb_err,
                        "Failed to restore scheduleNextRunAt after start_scheduled_runbook_execution error"
                    );
                }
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
               "updatedAt" = $1,
               "version" = "version" + 1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "RunnerJob"
               WHERE "deletedAt" IS NULL
                 AND (
                     ("status" = 'Pending' AND "claimDeadlineAt" IS NOT NULL AND "claimDeadlineAt" < $1)
                     OR ("status" IN ('Claimed', 'Running') AND "leaseExpiresAt" IS NOT NULL AND "leaseExpiresAt" < $1)
                     OR ("status" IN ('Claimed', 'Running') AND "leaseExpiresAt" IS NULL AND COALESCE("startedAt", "claimedAt", "createdAt") < $2)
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

/// Marks `Runner` rows offline when `lastAlive` is older than 5 minutes (and back online
/// clearing `markedOfflineAt` when fresh), and sweeps stale `KubernetesAiAgent` &
/// `ResourceAiAgent` rows offline (`#14407`, `#14470`, `#14471`).
async fn update_runner_live_status(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let cutoff = now - ChronoDuration::minutes(RUNNER_OFFLINE_MINUTES);
    let offline_res = sqlx::query(
        r#"UPDATE "Runner"
           SET "connectionStatus" = 'disconnected',
               "markedOfflineAt" = COALESCE("markedOfflineAt", $1),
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

    let online_res = sqlx::query(
        r#"UPDATE "Runner"
           SET "connectionStatus" = 'connected',
               "markedOfflineAt" = NULL,
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "Runner"
               WHERE "deletedAt" IS NULL
                 AND ("connectionStatus" IS NULL OR "connectionStatus" <> 'connected')
                 AND "lastAlive" IS NOT NULL
                 AND "lastAlive" >= $2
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

    let bridge_res = sweep_stale_bridge_ai_agents(&deps.pool, now).await?;

    Ok(offline_res
        .rows_affected()
        .saturating_add(online_res.rows_affected())
        .saturating_add(bridge_res))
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

/// Marks stale `ToolImportRun` rows stuck in `'Reading'` or `'Importing'` as `'Failed'`
/// (scrubbing stored `apiKey`, `snapshot`, `progress`, setting `completedAt` and `error`),
/// and expires `'ReadyToReview'` runs older than 24 hours to `'Expired'` (`#14407`).
async fn sweep_stale_tool_imports(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let cutoff = now - ChronoDuration::minutes(TOOL_IMPORT_STALE_MINUTES);
    let failed_res = sqlx::query(
        r#"UPDATE "ToolImportRun"
           SET "status" = 'Failed',
               "apiKey" = NULL,
               "snapshot" = NULL,
               "progress" = NULL,
               "error" = CASE
                   WHEN "status" = 'Reading' THEN 'The read stopped before it finished. Read the tool again.'
                   ELSE 'The import stopped before it finished. What it created is kept: run the import again to bring over the rest.'
               END,
               "completedAt" = $1,
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "ToolImportRun"
               WHERE "deletedAt" IS NULL
                 AND "status" = ANY(ARRAY['Reading', 'Importing'])
                 AND "updatedAt" < $2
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

    let review_cutoff = now - ChronoDuration::hours(TOOL_IMPORT_REVIEW_EXPIRES_HOURS);
    let expired_res = sqlx::query(
        r#"UPDATE "ToolImportRun"
           SET "status" = 'Expired',
               "apiKey" = NULL,
               "snapshot" = NULL,
               "completedAt" = $1,
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "ToolImportRun"
               WHERE "deletedAt" IS NULL
                 AND "status" = 'ReadyToReview'
                 AND "updatedAt" < $2
               ORDER BY "_id" ASC
               LIMIT $3
           )"#,
    )
    .bind(now)
    .bind(review_cutoff)
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;

    Ok(failed_res
        .rows_affected()
        .saturating_add(expired_res.rows_affected()))
}

/// `ToolImport:RunToolImport` reads a tool or makes what was chosen, which
/// `ou-domain-platform` does (`tool_import::worker`, registered over this
/// default by the server). A job naming no run has nothing to do; a worker
/// without the platform's executor refuses a job naming one rather than
/// claiming a run it did not do.
async fn run_tool_import(
    _deps: &ExecutorDeps,
    ctx: &WorkerJobContext,
) -> Result<u64, HandlerError> {
    let data = ctx.payload.get("data").unwrap_or(&ctx.payload);
    let names_a_run = data
        .get("runId")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|id| Uuid::parse_str(id).is_ok());
    if !names_a_run {
        return Ok(0);
    }
    Err(HandlerError::Failed(
        "This worker cannot read tools or import from them: ToolImport:RunToolImport is run by the platform's executor."
            .to_string(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::find_job_spec;
    use crate::execution::JobDeadline;
    use ou_cache::LocalCacheBackend;
    use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
    use std::sync::Arc;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn test_deps(pool: &sqlx::PgPool) -> ExecutorDeps {
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        );
        let cache = Arc::new(LocalCacheBackend::new(1_000));
        ExecutorDeps::new(pool.clone(), Arc::new(service), cache.clone()).with_pubsub(cache)
    }

    async fn run_spec(deps: &ExecutorDeps, name: &str) -> Result<JobExecutionResult, HandlerError> {
        let spec = find_job_spec(name, false)
            .ok_or_else(|| HandlerError::Failed(format!("unknown job spec {name}")))?;
        let ctx = WorkerJobContext::new(name, spec.queue, json!({}), JobDeadline::none());
        AiAndPlatformExecutor::new(deps.clone())
            .execute(spec, &ctx)
            .await
    }

    async fn insert_project(
        pool: &sqlx::PgPool,
        name: &str,
        auto_inc: bool,
        auto_alert: bool,
    ) -> Result<Uuid, sqlx::Error> {
        let slug = format!("{}-{}", name.to_ascii_lowercase(), Uuid::new_v4().simple());
        sqlx::query_scalar(
            r#"INSERT INTO "Project" (
                   version, name, slug, "isBlocked", "enableAi",
                   "enableAutomaticIncidentInvestigation", "enableAutomaticAlertInvestigation"
               )
               VALUES (1, $1, $2, FALSE, TRUE, $3, $4)
               RETURNING "_id""#,
        )
        .bind(name)
        .bind(slug)
        .bind(auto_inc)
        .bind(auto_alert)
        .fetch_one(pool)
        .await
    }

    #[tokio::test]
    async fn pg_verify_remediations_checks_execution_and_monitors_never_blindly_verifies(
    ) -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let deps = test_deps(&pool);
        let now = Utc::now();
        let project_id = insert_project(&pool, "VerifyRem", true, true).await?;

        let open_state: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "IncidentState" (version, "projectId", name, slug, color, "order", "isCreatedState", "isResolvedState")
               VALUES (1, $1, 'Created', 'created', '#ef4444', 1, TRUE, FALSE) RETURNING "_id""#,
        )
        .bind(project_id)
        .fetch_one(&pool)
        .await?;
        let resolved_state: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "IncidentState" (version, "projectId", name, slug, color, "order", "isCreatedState", "isResolvedState")
               VALUES (1, $1, 'Resolved', 'resolved', '#10b981', 3, FALSE, TRUE) RETURNING "_id""#,
        )
        .bind(project_id)
        .fetch_one(&pool)
        .await?;

        let down_status: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "MonitorStatus" (version, "projectId", name, slug, color, "isOperationalState", priority)
               VALUES (1, $1, 'Offline', 'offline', '#ef4444', FALSE, 2) RETURNING "_id""#,
        )
        .bind(project_id)
        .fetch_one(&pool)
        .await?;
        let up_status: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "MonitorStatus" (version, "projectId", name, slug, color, "isOperationalState", priority)
               VALUES (1, $1, 'Operational', 'operational', '#10b981', TRUE, 1) RETURNING "_id""#,
        )
        .bind(project_id)
        .fetch_one(&pool)
        .await?;

        let sev_id: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "IncidentSeverity" (version, "projectId", name, slug, color, "order")
               VALUES (1, $1, 'Sev1', 'sev1', '#ef4444', 1) RETURNING "_id""#,
        )
        .bind(project_id)
        .fetch_one(&pool)
        .await?;

        let runbook_id: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Runbook" (version, "projectId", name, slug, "isEnabled")
               VALUES (1, $1, 'Restart API', 'restart-api', TRUE) RETURNING "_id""#,
        )
        .bind(project_id)
        .fetch_one(&pool)
        .await?;

        // Case A: Monitor still unhealthy past deadline -> MUST be Failed (never Verified!)
        let mon_down: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Monitor" (version, "projectId", name, slug, "monitorType", "currentMonitorStatusId")
               VALUES (1, $1, 'API Down', 'api-down', 'API', $2) RETURNING "_id""#,
        )
        .bind(project_id)
        .bind(down_status)
        .fetch_one(&pool)
        .await?;
        let inc_down: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Incident" (version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId")
               VALUES (1, $1, 'Outage A', 'outage-a', $2, $3) RETURNING "_id""#,
        )
        .bind(project_id)
        .bind(open_state)
        .bind(sev_id)
        .fetch_one(&pool)
        .await?;
        sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
            .bind(inc_down)
            .bind(mon_down)
            .execute(&pool)
            .await?;
        let exec_ok_a: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "RunbookExecution" (version, "projectId", "runbookId", "runbookNameSnapshot", status, "triggerType")
               VALUES (1, $1, $2, 'Restart API', 'Completed', 'Manual') RETURNING "_id""#,
        )
        .bind(project_id)
        .bind(runbook_id)
        .fetch_one(&pool)
        .await?;
        let sug_down: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "AutoRemediationSuggestion" (
                   version, "projectId", "incidentId", status, "executionMode", "suggestionType",
                   "runbookExecutionId", "verificationStatus", "verificationDeadlineAt",
                   "autoResolveOnRecovery"
               )
               VALUES (1, $1, $2, 'Approved', 'Suggest', 'Runbook', $3, 'Pending', $4, TRUE)
               RETURNING "_id""#,
        )
        .bind(project_id)
        .bind(inc_down)
        .bind(exec_ok_a)
        .bind(now - ChronoDuration::minutes(5))
        .fetch_one(&pool)
        .await?;

        // Case B: Monitor operational + Completed runbook + autoResolveOnRecovery -> Verified + Resolved!
        let mon_up: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Monitor" (version, "projectId", name, slug, "monitorType", "currentMonitorStatusId")
               VALUES (1, $1, 'API Up', 'api-up', 'API', $2) RETURNING "_id""#,
        )
        .bind(project_id)
        .bind(up_status)
        .fetch_one(&pool)
        .await?;
        let inc_up: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Incident" (version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId")
               VALUES (1, $1, 'Outage B', 'outage-b', $2, $3) RETURNING "_id""#,
        )
        .bind(project_id)
        .bind(open_state)
        .bind(sev_id)
        .fetch_one(&pool)
        .await?;
        sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
            .bind(inc_up)
            .bind(mon_up)
            .execute(&pool)
            .await?;
        let exec_ok_b: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "RunbookExecution" (version, "projectId", "runbookId", "runbookNameSnapshot", status, "triggerType")
               VALUES (1, $1, $2, 'Restart API', 'Completed', 'Manual') RETURNING "_id""#,
        )
        .bind(project_id)
        .bind(runbook_id)
        .fetch_one(&pool)
        .await?;
        let sug_up: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "AutoRemediationSuggestion" (
                   version, "projectId", "incidentId", status, "executionMode", "suggestionType",
                   "runbookExecutionId", "verificationStatus", "verificationDeadlineAt",
                   "autoResolveOnRecovery"
               )
               VALUES (1, $1, $2, 'AutoExecuted', 'FullAuto', 'Runbook', $3, 'Pending', $4, TRUE)
               RETURNING "_id""#,
        )
        .bind(project_id)
        .bind(inc_up)
        .bind(exec_ok_b)
        .bind(now + ChronoDuration::minutes(10))
        .fetch_one(&pool)
        .await?;

        // Case C: No linked monitors past deadline -> Skipped (never blindly Verified!)
        let inc_no_mon: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Incident" (version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId")
               VALUES (1, $1, 'Outage C', 'outage-c', $2, $3) RETURNING "_id""#,
        )
        .bind(project_id)
        .bind(open_state)
        .bind(sev_id)
        .fetch_one(&pool)
        .await?;
        let sug_nomon: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "AutoRemediationSuggestion" (
                   version, "projectId", "incidentId", status, "executionMode", "suggestionType",
                   "runbookExecutionId", "verificationStatus", "verificationDeadlineAt"
               )
               VALUES (1, $1, $2, 'Approved', 'Suggest', 'Runbook', $3, 'Pending', $4)
               RETURNING "_id""#,
        )
        .bind(project_id)
        .bind(inc_no_mon)
        .bind(exec_ok_b)
        .bind(now - ChronoDuration::minutes(5))
        .fetch_one(&pool)
        .await?;

        // Case D: Runbook Failed before deadline -> Failed immediately!
        let exec_fail: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "RunbookExecution" (version, "projectId", "runbookId", "runbookNameSnapshot", status, "triggerType")
               VALUES (1, $1, $2, 'Restart API', 'Failed', 'Manual') RETURNING "_id""#,
        )
        .bind(project_id)
        .bind(runbook_id)
        .fetch_one(&pool)
        .await?;
        let sug_fail: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "AutoRemediationSuggestion" (
                   version, "projectId", "incidentId", status, "executionMode", "suggestionType",
                   "runbookExecutionId", "verificationStatus", "verificationDeadlineAt"
               )
               VALUES (1, $1, $2, 'Approved', 'Suggest', 'Runbook', $3, 'Pending', $4)
               RETURNING "_id""#,
        )
        .bind(project_id)
        .bind(inc_down)
        .bind(exec_fail)
        .bind(now + ChronoDuration::minutes(15))
        .fetch_one(&pool)
        .await?;

        run_spec(&deps, "AutoRemediation:VerifyRemediations").await?;

        let status_a: String = sqlx::query_scalar(
            r#"SELECT "verificationStatus" FROM "AutoRemediationSuggestion" WHERE "_id" = $1"#,
        )
        .bind(sug_down)
        .fetch_one(&pool)
        .await?;
        assert_eq!(status_a, "Failed");
        let inc_down_state: Uuid = sqlx::query_scalar(
            r#"SELECT "currentIncidentStateId" FROM "Incident" WHERE "_id" = $1"#,
        )
        .bind(inc_down)
        .fetch_one(&pool)
        .await?;
        assert_eq!(
            inc_down_state, open_state,
            "failed verification must NOT resolve incident"
        );

        let status_b: String = sqlx::query_scalar(
            r#"SELECT "verificationStatus" FROM "AutoRemediationSuggestion" WHERE "_id" = $1"#,
        )
        .bind(sug_up)
        .fetch_one(&pool)
        .await?;
        assert_eq!(status_b, "Verified");
        let inc_up_state: Uuid = sqlx::query_scalar(
            r#"SELECT "currentIncidentStateId" FROM "Incident" WHERE "_id" = $1"#,
        )
        .bind(inc_up)
        .fetch_one(&pool)
        .await?;
        assert_eq!(
            inc_up_state, resolved_state,
            "verified remediation with autoResolveOnRecovery should resolve incident"
        );

        let status_c: String = sqlx::query_scalar(
            r#"SELECT "verificationStatus" FROM "AutoRemediationSuggestion" WHERE "_id" = $1"#,
        )
        .bind(sug_nomon)
        .fetch_one(&pool)
        .await?;
        assert_eq!(status_c, "Skipped");

        let status_d: String = sqlx::query_scalar(
            r#"SELECT "verificationStatus" FROM "AutoRemediationSuggestion" WHERE "_id" = $1"#,
        )
        .bind(sug_fail)
        .fetch_one(&pool)
        .await?;
        assert_eq!(status_d, "Failed");

        Ok(())
    }

    /// An admission that says the project's daily AI limit is reached, and counts its asks.
    #[derive(Debug, Default)]
    struct LimitReached {
        asked: std::sync::atomic::AtomicUsize,
    }

    #[async_trait::async_trait]
    impl InvestigationAdmission for LimitReached {
        async fn queueing_must_skip(
            &self,
            _project_id: Uuid,
            incident_id: Option<Uuid>,
            alert_id: Option<Uuid>,
        ) -> Option<(String, String)> {
            self.asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            (incident_id.is_some() != alert_id.is_some()).then(|| {
                (
                    "project_daily_limit_reached".to_string(),
                    "The project reached its daily AI limit.".to_string(),
                )
            })
        }
    }

    /// When a rule's wait ends while the project's daily AI limit is reached, nothing is
    /// queued: the incident says why, so the limit catch-up finds it after midnight UTC.
    #[tokio::test]
    async fn pg_a_wait_that_ends_past_the_daily_limit_queues_nothing_and_says_why() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let admission = Arc::new(LimitReached::default());
        let deps =
            test_deps(&pool).with_investigation_admission(
                Arc::clone(&admission) as Arc<dyn InvestigationAdmission>
            );
        let now = Utc::now();
        let project_id = insert_project(&pool, "InvLimit", true, true).await?;
        let open_state: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "IncidentState" (version, "projectId", name, slug, color, "order", "isCreatedState", "isResolvedState")
               VALUES (1, $1, 'Open', 'open-limit', '#ef4444', 1, TRUE, FALSE) RETURNING "_id""#,
        )
        .bind(project_id)
        .fetch_one(&pool)
        .await?;
        let sev_id: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "IncidentSeverity" (version, "projectId", name, slug, color, "order")
               VALUES (1, $1, 'Sev1', 'sev1-limit', '#ef4444', 1) RETURNING "_id""#,
        )
        .bind(project_id)
        .fetch_one(&pool)
        .await?;
        let waited: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Incident" (
                   version, "projectId", title, slug, "currentIncidentStateId",
                   "incidentSeverityId", "aiInvestigationWaitUntil"
               )
               VALUES (1, $1, 'Waited Inc', 'waited-inc', $2, $3, $4) RETURNING "_id""#,
        )
        .bind(project_id)
        .bind(open_state)
        .bind(sev_id)
        .bind(now - ChronoDuration::minutes(2))
        .fetch_one(&pool)
        .await?;

        run_spec(&deps, "AIChat:InvestigateAfterRuleWait").await?;

        assert_eq!(admission.asked.load(std::sync::atomic::Ordering::SeqCst), 1);
        let runs: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "AIRun" WHERE "triggeredByIncidentId" = $1"#,
        )
        .bind(waited)
        .fetch_one(&pool)
        .await?;
        assert_eq!(runs, 0, "nothing is queued past the daily limit");
        let (code, wait_until): (Option<String>, Option<DateTime<Utc>>) = sqlx::query_as(
            r#"SELECT "aiInvestigationDecision"->>'code', "aiInvestigationWaitUntil"
                 FROM "Incident" WHERE "_id" = $1"#,
        )
        .bind(waited)
        .fetch_one(&pool)
        .await?;
        assert_eq!(code.as_deref(), Some("project_daily_limit_reached"));
        assert_eq!(wait_until, None, "the wait is over");
        Ok(())
    }

    #[tokio::test]
    async fn pg_investigation_queue_rule_wait_and_daily_limit_catchup_enqueue_real_runs(
    ) -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let deps = test_deps(&pool);
        let now = Utc::now();
        let project_id = insert_project(&pool, "InvJobs", true, true).await?;

        // Set daily limit reached yesterday so catch-up runs.
        sqlx::query(r#"UPDATE "Project" SET "aiDailyTokenLimitReachedAt" = $2 WHERE "_id" = $1"#)
            .bind(project_id)
            .bind(now - ChronoDuration::hours(26))
            .execute(&pool)
            .await?;

        let open_state: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "IncidentState" (version, "projectId", name, slug, color, "order", "isCreatedState", "isResolvedState")
               VALUES (1, $1, 'Open', 'open-inv', '#ef4444', 1, TRUE, FALSE) RETURNING "_id""#,
        )
        .bind(project_id)
        .fetch_one(&pool)
        .await?;
        let sev_id: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "IncidentSeverity" (version, "projectId", name, slug, color, "order")
               VALUES (1, $1, 'Sev1', 'sev1-inv', '#ef4444', 1) RETURNING "_id""#,
        )
        .bind(project_id)
        .fetch_one(&pool)
        .await?;

        // 1. ProcessQueuedInvestigations: expires >30m Investigation, spares CodeFix, dispatches fresh Investigation.
        let expired_inv: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "AIRun" (version, "projectId", "runType", status, "createdAt")
               VALUES (1, $1, 'Investigation', 'Queued', $2) RETURNING "_id""#,
        )
        .bind(project_id)
        .bind(now - ChronoDuration::minutes(35))
        .fetch_one(&pool)
        .await?;
        let old_codefix: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "AIRun" (version, "projectId", "runType", status, "createdAt")
               VALUES (1, $1, 'CodeFix', 'Queued', $2) RETURNING "_id""#,
        )
        .bind(project_id)
        .bind(now - ChronoDuration::minutes(45))
        .fetch_one(&pool)
        .await?;
        let fresh_inv: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "AIRun" (version, "projectId", "runType", status, "createdAt")
               VALUES (1, $1, 'Investigation', 'Queued', $2) RETURNING "_id""#,
        )
        .bind(project_id)
        .bind(now - ChronoDuration::minutes(1))
        .fetch_one(&pool)
        .await?;

        run_spec(&deps, "AIChat:ProcessQueuedInvestigations").await?;

        assert_eq!(
            sqlx::query_scalar::<_, String>(r#"SELECT status FROM "AIRun" WHERE "_id" = $1"#)
                .bind(expired_inv)
                .fetch_one(&pool)
                .await?,
            "Cancelled"
        );
        assert_eq!(
            sqlx::query_scalar::<_, String>(r#"SELECT status FROM "AIRun" WHERE "_id" = $1"#)
                .bind(old_codefix)
                .fetch_one(&pool)
                .await?,
            "Queued",
            "CodeFix run must NOT be cancelled by ProcessQueuedInvestigations"
        );
        let enqueued_count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "ou_jobs" WHERE queue = 'AIInvestigation' AND payload->>'runId' = $1"#,
        )
        .bind(fresh_inv.to_string())
        .fetch_one(&pool)
        .await?;
        assert_eq!(
            enqueued_count, 1,
            "due Queued run must be dispatched to AIInvestigation queue"
        );

        // Mark fresh_inv completed so lane is not busy for catch-up test.
        sqlx::query(r#"UPDATE "AIRun" SET status = 'Completed' WHERE "_id" = $1"#)
            .bind(fresh_inv)
            .execute(&pool)
            .await?;

        // 2. InvestigateAfterRuleWait queues an Investigation AIRun for an open incident.
        let wait_inc: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Incident" (
                   version, "projectId", title, slug, "currentIncidentStateId",
                   "incidentSeverityId", "aiInvestigationWaitUntil"
               )
               VALUES (1, $1, 'Wait Inc', 'wait-inc', $2, $3, $4) RETURNING "_id""#,
        )
        .bind(project_id)
        .bind(open_state)
        .bind(sev_id)
        .bind(now - ChronoDuration::minutes(2))
        .fetch_one(&pool)
        .await?;
        run_spec(&deps, "AIChat:InvestigateAfterRuleWait").await?;
        let wait_run_exists: bool = sqlx::query_scalar(
            r#"SELECT EXISTS(SELECT 1 FROM "AIRun" WHERE "triggeredByIncidentId" = $1 AND "runType" = 'Investigation' AND status = 'Queued')"#,
        )
        .bind(wait_inc)
        .fetch_one(&pool)
        .await?;
        assert!(
            wait_run_exists,
            "rule-wait job must create Queued Investigation AIRun"
        );

        // Mark wait_inc run completed so lane isn't busy for daily-limit catchup.
        sqlx::query(
            r#"UPDATE "AIRun" SET status = 'Completed' WHERE "triggeredByIncidentId" = $1"#,
        )
        .bind(wait_inc)
        .execute(&pool)
        .await?;

        // 3. InvestigateAfterDailyLimitReset preserves Project timestamp & queues skipped incident.
        let limit_inc: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Incident" (
                   version, "projectId", title, slug, "currentIncidentStateId",
                   "incidentSeverityId", "aiInvestigationDecision", "createdAt"
               )
               VALUES (1, $1, 'Limit Inc', 'limit-inc', $2, $3, '{"code":"project_daily_limit_reached"}'::jsonb, $4)
               RETURNING "_id""#,
        )
        .bind(project_id)
        .bind(open_state)
        .bind(sev_id)
        .bind(now - ChronoDuration::hours(2))
        .fetch_one(&pool)
        .await?;
        run_spec(&deps, "AIChat:InvestigateAfterDailyLimitReset").await?;

        let proj_ts_kept: bool = sqlx::query_scalar(
            r#"SELECT "aiDailyTokenLimitReachedAt" IS NOT NULL FROM "Project" WHERE "_id" = $1"#,
        )
        .bind(project_id)
        .fetch_one(&pool)
        .await?;
        assert!(
            proj_ts_kept,
            "Project.aiDailyTokenLimitReachedAt must be preserved as lookback index"
        );
        let limit_run_exists: bool = sqlx::query_scalar(
            r#"SELECT EXISTS(SELECT 1 FROM "AIRun" WHERE "triggeredByIncidentId" = $1 AND "runType" = 'Investigation' AND status = 'Queued')"#,
        )
        .bind(limit_inc)
        .fetch_one(&pool)
        .await?;
        assert!(
            limit_run_exists,
            "daily-limit catch-up must enqueue skipped incident"
        );

        Ok(())
    }

    #[tokio::test]
    async fn pg_tokens_tool_import_bridge_agents_and_stranded_command_plan_parity() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let deps = test_deps(&pool);
        let now = Utc::now();
        let project_id = insert_project(&pool, "OpsParity", true, true).await?;

        // 1. RevokeMintedRepositoryTokens revokes expired tokens and spares active ones.
        let expired_tok: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "CodeRepositoryMintedToken" (
                   version, "projectId", "workerId", provider, "hostProjectId", "hostTokenId", "expiresAt"
               )
               VALUES (1, $1, $2, 'GitLab', '123', 'tok-1', $3) RETURNING "_id""#,
        )
        .bind(project_id)
        .bind(Uuid::new_v4())
        .bind(now - ChronoDuration::minutes(5))
        .fetch_one(&pool)
        .await?;
        let active_tok: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "CodeRepositoryMintedToken" (
                   version, "projectId", "workerId", provider, "hostProjectId", "hostTokenId", "expiresAt"
               )
               VALUES (1, $1, $2, 'GitLab', '123', 'tok-2', $3) RETURNING "_id""#,
        )
        .bind(project_id)
        .bind(Uuid::new_v4())
        .bind(now + ChronoDuration::hours(2))
        .fetch_one(&pool)
        .await?;
        run_spec(&deps, "AIAgent:RevokeMintedRepositoryTokens").await?;
        let expired_revoked: bool = sqlx::query_scalar(
            r#"SELECT "revokedAt" IS NOT NULL FROM "CodeRepositoryMintedToken" WHERE "_id" = $1"#,
        )
        .bind(expired_tok)
        .fetch_one(&pool)
        .await?;
        let active_revoked: bool = sqlx::query_scalar(
            r#"SELECT "revokedAt" IS NOT NULL FROM "CodeRepositoryMintedToken" WHERE "_id" = $1"#,
        )
        .bind(active_tok)
        .fetch_one(&pool)
        .await?;
        assert!(expired_revoked);
        assert!(!active_revoked);

        // 2. SweepStaleToolImports clears apiKey on Failed and expires old ReadyToReview.
        let stale_import: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "ToolImportRun" (version, "projectId", source, status, "apiKey", "updatedAt")
               VALUES (1, $1, 'Datadog', 'Reading', 'secret-dd-key', $2) RETURNING "_id""#,
        )
        .bind(project_id)
        .bind(now - ChronoDuration::minutes(45))
        .fetch_one(&pool)
        .await?;
        let expired_review: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "ToolImportRun" (version, "projectId", source, status, "apiKey", "updatedAt")
               VALUES (1, $1, 'Datadog', 'ReadyToReview', 'secret-dd-key-2', $2) RETURNING "_id""#,
        )
        .bind(project_id)
        .bind(now - ChronoDuration::hours(30))
        .fetch_one(&pool)
        .await?;
        run_spec(&deps, "ToolImport:SweepStaleToolImports").await?;
        let (st1, key1): (String, Option<String>) =
            sqlx::query_as(r#"SELECT status, "apiKey" FROM "ToolImportRun" WHERE "_id" = $1"#)
                .bind(stale_import)
                .fetch_one(&pool)
                .await?;
        assert_eq!(st1, "Failed");
        assert!(
            key1.is_none(),
            "apiKey must be scrubbed on failed ToolImportRun"
        );
        let (st2, key2): (String, Option<String>) =
            sqlx::query_as(r#"SELECT status, "apiKey" FROM "ToolImportRun" WHERE "_id" = $1"#)
                .bind(expired_review)
                .fetch_one(&pool)
                .await?;
        assert_eq!(st2, "Expired");
        assert!(
            key2.is_none(),
            "apiKey must be scrubbed on expired ToolImportRun"
        );

        // 3. Stale KubernetesAiAgent & ResourceAiAgent are swept offline by Runner:UpdateLiveStatus.
        let cluster_id: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "KubernetesCluster" (version, "projectId", name, slug, "clusterIdentifier")
               VALUES (1, $1, 'prod-k8s', 'prod-k8s', 'prod-k8s') RETURNING "_id""#,
        )
        .bind(project_id)
        .fetch_one(&pool)
        .await?;
        let k8s_agent_id: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "KubernetesAiAgent" (version, "projectId", "kubernetesClusterId", "connectionStatus", "lastAliveAt")
               VALUES (1, $1, $2, 'connected', $3) RETURNING "_id""#,
        )
        .bind(project_id)
        .bind(cluster_id)
        .bind(now - ChronoDuration::minutes(10))
        .fetch_one(&pool)
        .await?;
        let res_agent_id: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "ResourceAiAgent" (version, "projectId", "resourceType", "resourceId", "connectionStatus", "lastAliveAt")
               VALUES (1, $1, 'Host', $2, 'connected', $3) RETURNING "_id""#,
        )
        .bind(project_id)
        .bind(Uuid::new_v4())
        .bind(now - ChronoDuration::minutes(10))
        .fetch_one(&pool)
        .await?;
        run_spec(&deps, "Runner:UpdateLiveStatus").await?;
        assert_eq!(
            sqlx::query_scalar::<_, String>(
                r#"SELECT "connectionStatus" FROM "KubernetesAiAgent" WHERE "_id" = $1"#
            )
            .bind(k8s_agent_id)
            .fetch_one(&pool)
            .await?,
            "disconnected"
        );
        assert_eq!(
            sqlx::query_scalar::<_, String>(
                r#"SELECT "connectionStatus" FROM "ResourceAiAgent" WHERE "_id" = $1"#
            )
            .bind(res_agent_id)
            .fetch_one(&pool)
            .await?,
            "disconnected"
        );

        // 4. Stranded Planning CommandPlan with executed command settles to AutoExecuted + Pending verification.
        let stranded_exec: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "AutoRemediationSuggestion" (
                   version, "projectId", status, "executionMode", "suggestionType",
                   "commandPlan", "createdAt", "updatedAt"
               )
               VALUES (
                   1, $1, 'Planning', 'FullAuto', 'CommandPlan',
                   '{"executionStatus":"Running","commands":[{"sequence":1,"command":"kubectl rollout restart deploy/api","status":"Running"}]}'::jsonb,
                   $2, $2
               ) RETURNING "_id""#,
        )
        .bind(project_id)
        .bind(now - ChronoDuration::minutes(40))
        .fetch_one(&pool)
        .await?;
        run_spec(&deps, "AutoRemediation:SettleStrandedSuggestions").await?;
        let (s_status, s_verify): (String, Option<String>) = sqlx::query_as(
            r#"SELECT status, "verificationStatus" FROM "AutoRemediationSuggestion" WHERE "_id" = $1"#,
        )
        .bind(stranded_exec)
        .fetch_one(&pool)
        .await?;
        assert_eq!(s_status, "AutoExecuted");
        assert_eq!(s_verify.as_deref(), Some("Pending"));

        Ok(())
    }
}
