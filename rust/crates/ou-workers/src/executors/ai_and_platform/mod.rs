//! Production executors for AI, AI Chat, AI Insights, AutoRemediation,
//! InstanceHealth, ServerAlerts, Maintenance (HardDelete), Platform, Workflow,
//! Runbook, Runner, Certificates, and Integrations (13 domains, 70 core jobs).
//!
//! The `run_on_startup` jobs in these domains (`CredentialsAtRest:EncryptInPlace`,
//! `PresentedKeys:ProtectAtRest`, `ProjectSsoConsents:CarryOver`,
//! `ShownImages:RecordMissedDuringUpgrade`) execute purely
//! against local Postgres/env with zero outbound internet calls and finish in milliseconds
//! on an empty baseline database. (`CoreSSL:EnsurePrimaryHostCertificate`, which orders
//! `HOST`'s certificate, is `ou_domain_core`'s.) `InstanceUpdate:CheckForNewVersion` also runs
//! on startup, as Node's did: it asks GitHub (`LATEST_RELEASE_CHECK_URL`,
//! `SECURITY_ADVISORIES_CHECK_URL`) at most once in 12 hours, and not within 60
//! minutes of any try, unless `DISABLE_UPDATE_CHECK` is set (see
//! [`crate::update_check`]).

mod presented_keys;
mod runbooks;
mod shared_keys;
#[cfg(test)]
mod tests;

use crate::instance_check_in::InstanceCheckIn;
use presented_keys::*;
use runbooks::*;

pub(super) use crate::catalog::{
    DomainExecutorRegistry, DomainJobExecutor, JobDomain, JobExecutionResult, JobSpec,
};
pub(super) use crate::cron::{HandlerError, WorkerJobContext};
pub(super) use crate::execution::JobDeadline;
pub(super) use crate::executors::ai_agent_status;
pub(super) use crate::executors::code_fix_queue;
pub(super) use crate::executors::platform_jobs;
pub(super) use crate::executors::retention;
pub(super) use crate::executors::runner_status;
pub(super) use crate::executors::status_page_subscribers;
pub(super) use crate::executors::support::{failed, ExecutorDeps};
pub(super) use crate::executors::{
    finding_alerts, health_record, instance_capacity, served_certificate,
};
pub(super) use crate::executors::{
    workflow_failing, workspace_reaction_notes, workspace_summaries,
};
pub(super) use async_trait::async_trait;
pub(super) use chrono::{DateTime, Duration as ChronoDuration, Utc};
pub(super) use ou_admin::ingress_certificates::strip_port;
pub(super) use ou_crypto::{
    encrypt, legacy_hash_bare, try_read_stored_value, ENCRYPTED_VALUE_PREFIX,
};
pub(super) use ou_jobs::PgJobQueue;
pub(super) use ou_tz::Tz;
pub(super) use serde_json::{json, Map, Value};
pub(super) use sqlx::Row;
pub(super) use std::sync::Arc;
pub(super) use uuid::Uuid;

pub(super) const BATCH_LIMIT: i64 = 500;
pub(super) const AI_AGENT_BRIDGE_OFFLINE_MINUTES: i64 = 5;
pub(super) const WORKFLOW_TIMEOUT_MINUTES: i64 = 10;
pub(super) const RUNBOOK_STUCK_GRACE_MINUTES: i64 = 15;
pub(super) const RUNBOOK_MAX_TIMEOUT_EXECUTIONS_PER_RUN: i64 = 100;
pub(super) const RUNNER_JOB_CLAIMED_UNLEASED_GRACE_MINUTES: i64 = 10;
pub(super) const EXPIRED_CERT_GRACE_DAYS: i64 = 30;
pub(super) const EXPIRED_CERT_MAX_PER_RUN: i64 = 100;
pub(super) const PROTECTED_AT_REST_MARKER: &str = "ProtectPresentedKeysAtRest";
/// The mark that every lookup hash was checked. They are checked once more where an earlier check
/// left its own (`RepairPresentedKeyLookupHashes`): keys made for Vercel resources since then may
/// be stored under a hash that nothing is looked up by.
pub(super) const REPAIR_LOOKUP_HASHES_MARKER: &str = "RepairPresentedKeyLookupHashesAgain";
/// The mark that it is written down which project each key is of that records had at the update.
pub(super) const KEYS_WRITTEN_DOWN_MARKER: &str = "WriteDownWhoseKeysAre";
/// The same, done once more a day later: an update may leave a server of the release before running
/// for a while, and that one gives records keys without writing down whose they are.
pub(super) const KEYS_WRITTEN_DOWN_AGAIN_MARKER: &str = "WriteDownWhoseKeysAreAgain";
pub(super) const STORED_HASH_PREFIX: &str = "sha256$";
pub(super) const STORED_HASH_SQL_PATTERN: &str = "^sha256\\$[0-9a-f]{64}$";
pub(super) const RUNBOOK_STEP_INTERRUPTED_MESSAGE: &str = "This step stopped being tracked because the server running it restarted or stopped responding. It may have partially run — check the target system before running this runbook again.";

/// What `AIInsight:ScanForInsights` says in a worker composition that did not register
/// `ou-ai`'s scan for it (the app does).
pub const AI_INSIGHT_SCAN_NOT_REGISTERED: &str = "AIInsight:ScanForInsights runs from ou-ai's insight scan, which this worker composition does not register; no project was scanned.";

/// Registers executors for all 13 AI, platform, health, workflow, runbook,
/// certificate, and integration domains.
pub fn register(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    let executor: Arc<dyn DomainJobExecutor> =
        Arc::new(AiAndPlatformExecutor { deps: deps.clone() });
    for domain in [
        JobDomain::Ai,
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
    runner_status::register_notice(registry, deps);
    ai_agent_status::register_notice(registry, deps);
    workflow_failing::register_notice(registry, deps);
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
            // AI Chat: the queue of OneUptime AI's runs is `ou_ai`'s, which the server registers
            // over this one (`RUN_BY_A_DOMAIN_CRATE`).
            "AIChat:TimeoutStuckRuns"
            | "AIChat:ProcessQueuedInvestigations"
            | "AIChat:InvestigateAfterRuleWait"
            | "AIChat:InvestigateAfterDailyLimitReset" => {
                return Err(HandlerError::Failed(format!(
                    "{} is run by the queue of OneUptime AI's runs (ou_ai::run_queue), which this process did not register.",
                    spec.name
                )));
            }
            // AI & AI Agent
            "AIAgent:FailOrphanedQueuedCodeFixRuns" => {
                code_fix_queue::fail_orphaned_queued_runs(&self.deps, &ctx.deadline).await?
            }
            "AIAgent:UpdateConnectionStatus" => {
                let run =
                    ai_agent_status::update_ai_agent_connection_status(&self.deps, &ctx.deadline)
                        .await?;
                // The Kubernetes and resource AI agents' bridges are swept offline here too.
                let swept = sweep_stale_bridge_ai_agents(&self.deps.pool, Utc::now()).await?;
                run.moved().saturating_add(swept)
            }
            // Revoking a token asks GitLab, through the repository's connection: it is
            // `ou_ai`'s (the minted tokens of `ou_code_host`), which the server registers over
            // this one. Marking a token revoked without asking GitLab would leave it good.
            "AIAgent:RevokeMintedRepositoryTokens" => {
                return Err(HandlerError::Failed(format!(
                    "{} is run by the minted token executor (ou_code_host::minted_tokens), which this process did not register.",
                    spec.name
                )));
            }
            // It reads each pull request from its code host: it is
            // `ou_ai::code_fix::pull_request_sync`'s, which the server registers over this one.
            "AIAgent:SyncPullRequestStates" => {
                return Err(HandlerError::Failed(format!(
                    "{} is run by the AI pull request sync (ou_ai::code_fix::pull_request_sync), which this process did not register.",
                    spec.name
                )));
            }
            // Polling a code host and reviewing a pull request read its host, its production
            // and its data: they are `ou_ai::production_review`'s, which the server registers
            // over this one (`RUN_BY_A_DOMAIN_CRATE`).
            "AIAgent:FindPullRequestsToReviewInProduction"
            | "AIAgent:ReviewPullRequestsInProduction" => {
                return Err(HandlerError::Failed(format!(
                    "{} is run by the production reviews of pull requests (ou_ai::production_review), which this process did not register.",
                    spec.name
                )));
            }
            // Answering a run's GitHub thread writes as the OneUptime GitHub App: it is
            // `ou_ai::code_fix::github_run_outcome_sweep`'s, which the server registers over
            // this one.
            "AIAgent:ReportGitHubRunOutcomes" => {
                return Err(HandlerError::Failed(format!(
                    "{} is run by the GitHub run outcome executor (ou_ai::code_fix::github_run_outcome_sweep), which this process did not register.",
                    spec.name
                )));
            }
            // Checking a merged fix reads its deploys, its telemetry and its code host: it is
            // `ou_ai::code_fix::fix_production::verifier`'s, which the server registers over
            // this one.
            "AIAgent:VerifyFixesInProduction" => {
                return Err(HandlerError::Failed(format!(
                    "{} is run by the production checks of AI fixes (ou_ai::code_fix::fix_production::verifier), which this process did not register.",
                    spec.name
                )));
            }
            "AI:EvaluateAdaptiveAutonomy" => {
                return Err(HandlerError::Failed(format!(
                    "{} is run by the evaluator of OneUptime AI's rules and detectors (ou_ai::adaptive_autonomy), which this process did not register",
                    spec.name
                )));
            }
            // AI Insight: the scan reads what only `ou-ai` has (its redaction, its
            // detectors), so the app registers `ou_ai::insight_scan` for this job
            // (`RUN_BY_A_DOMAIN_CRATE`).
            "AIInsight:ScanForInsights" => {
                return Err(HandlerError::Failed(
                    AI_INSIGHT_SCAN_NOT_REGISTERED.to_string(),
                ));
            }
            // Auto-Remediation
            // What a stranded fix's run left undone is read from its plan and said on its
            // incident's or alert's feed: it is `ou_ai::auto_remediation::stranded`'s, which the
            // server registers over this one.
            "AutoRemediation:SettleStrandedSuggestions" | "AutoRemediation:VerifyRemediations" => {
                return Err(HandlerError::Failed(format!(
                    "{} is run by the jobs over OneUptime AI's fixes (ou_ai::auto_remediation), which this process did not register",
                    spec.name
                )));
            }
            // Instance Health & Server Alerts
            "InstanceHealth:EvaluateInstanceCapacity" => {
                instance_capacity::evaluate_instance_capacity(&self.deps, &ctx.deadline)
                    .await?
                    .checks_evaluated
            }
            "InstanceHealth:EvaluateClickhouseCapacity" => {
                super::clickhouse_pruning::evaluate_clickhouse_pruning(&self.deps, &ctx.deadline)
                    .await?
            }
            "InstanceHealth:EvaluateServedCertificate" => {
                served_certificate::evaluate_served_certificate(&self.deps, &ctx.deadline).await?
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
                retention::hard_delete_soft_deleted_items(&self.deps, &ctx.deadline, &ctx.report)
                    .await?
            }
            "HardDelete:HardDeleteOlderItemsInDatabase" => {
                retention::hard_delete_older_items(&self.deps, &ctx.deadline, &ctx.report).await?
            }
            // Platform (includes 5 run_on_startup jobs — zero outbound HTTP on empty baseline!)
            "CredentialsAtRest:EncryptInPlace" => {
                super::credentials_at_rest::encrypt_credentials_at_rest(&self.deps, &ctx.deadline)
                    .await?
            }
            "PresentedKeys:ProtectAtRest" => {
                protect_presented_keys_at_rest(&self.deps, &ctx.deadline).await?
            }
            "ProjectSsoConsents:CarryOver" => {
                super::sso_consents::carry_over_sso_consents(&self.deps, &ctx.deadline).await?
            }
            "ShownImages:RecordMissedDuringUpgrade" => {
                super::shown_images::record_missed_shown_images(&self.deps, &ctx.deadline).await?
            }
            "InstanceUpdate:CheckForNewVersion" => {
                crate::update_check::check_for_updates(&self.deps, &ctx.deadline).await?
            }
            "InstanceCheckIn:CheckIn" => match InstanceCheckIn::of(&self.deps.env) {
                Some(server) => u64::from(server.check_in().await),
                None => 0,
            },
            "ServerSending:CheckServerCredentials" => {
                platform_jobs::check_server_sending_credentials(&self.deps, &ctx.deadline).await?
            }
            "SignInSettingsCleared:SendEmail" => {
                super::sign_in_settings_cleared::send_sign_in_settings_cleared_email(
                    &self.deps, ctx,
                )
                .await?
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
                let run =
                    runner_status::update_runner_live_status(&self.deps, &ctx.deadline).await?;
                // The Kubernetes and resource AI agents' bridges are swept offline here too.
                let swept = sweep_stale_bridge_ai_agents(&self.deps.pool, Utc::now()).await?;
                run.moved().saturating_add(swept)
            }
            // Certificates
            "Certificates:RemoveExpiredUnownedCertificates" => {
                remove_expired_unowned_certificates(&self.deps, &ctx.deadline).await?
            }
            // Integrations
            "EmailRollup:FlushDueRollups" => {
                status_page_subscribers::flush_due_email_rollups(
                    &self.deps,
                    &ctx.deadline,
                    &ctx.report,
                )
                .await?
            }
            "ToolImport:SweepStaleToolImports" | "ToolImport:RunToolImport" => {
                return Err(HandlerError::Failed(format!(
                    "{} is run by ou_domain_platform::tool_import, which this process did not register.",
                    spec.name
                )));
            }
            "WorkspaceNotificationSummary:SendSummary" => {
                workspace_summaries::send_workspace_summaries(&self.deps, &ctx.deadline).await?
            }
            // Video call OAuth keepalive and incident call transcripts are run by `ou-app`,
            // which the server registers over this one (`RUN_BY_A_DOMAIN_CRATE`).
            "VideoCall:KeepVideoCallSignInsAlive"
            | "VideoCall:GetIncidentCallTranscripts"
            | "VideoCall:DeleteTranscriptsOfRemovedSignIns" => {
                return Err(HandlerError::Failed(format!(
                    "{} is run by ou_app's video call executor, which this process did not register.",
                    spec.name
                )));
            }
            "MicrosoftTeams:CheckApp" => {
                platform_jobs::check_microsoft_teams_app(&self.deps, &ctx.deadline).await?
            }
            "MicrosoftTeams:SyncReactionNotes" => {
                workspace_reaction_notes::sync_reaction_notes(&self.deps, &ctx.deadline).await?
            }
            "PushNotification:CheckExpoPushReceipts" => {
                platform_jobs::check_expo_push_receipts(&self.deps, &ctx.deadline).await?
            }
            "Telegram:PollUpdates" => {
                platform_jobs::poll_telegram_updates(&self.deps, &ctx.deadline).await?
            }
            "WorkspaceUserGroup:SyncUserGroups" => {
                super::workspace_user_groups::sync_workspace_user_groups(&self.deps, &ctx.deadline)
                    .await?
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

/// Sweeps stale `"KubernetesAiAgent"` and `"ResourceAiAgent"` rows whose `"lastAliveAt"` is
/// older than 5 minutes (or NULL) from `'connected'` to `'disconnected'` (`#14470`, `#14471`).
pub(super) async fn sweep_stale_bridge_ai_agents(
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

pub(super) async fn self_heartbeat(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let outcome = crate::self_heartbeat::send_self_heartbeat(deps, Utc::now()).await;
    Ok(u64::from(outcome.is_some()))
}

/// Marks timed-out `WorkflowLog` executions as `'Timeout'`.
pub(super) async fn timeout_workflow_jobs(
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

/// Removes expired `AcmeCertificate` rows unreferenced by any custom domain table
/// or the installation's primary `HOST`, leaving internal `__oneuptime_*` rows intact
/// (`GreenlockUtil.removeExpiredCertificatesNobodyOwns` + `CertificateOwners.getAll`).
pub(super) async fn remove_expired_unowned_certificates(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let cutoff = Utc::now() - ChronoDuration::days(EXPIRED_CERT_GRACE_DAYS);
    let primary_host = deps
        .env
        .get("HOST")
        .map(|host| strip_port(&host.trim().to_lowercase()).trim().to_string())
        .filter(|host| !host.is_empty());
    let res = sqlx::query(
        r#"DELETE FROM "AcmeCertificate" AS c
           WHERE c."expiresAt" IS NOT NULL
             AND c."expiresAt" < $1
             AND c."_id" IN (
                 SELECT ac."_id"
                 FROM "AcmeCertificate" AS ac
                 WHERE ac."expiresAt" IS NOT NULL
                   AND ac."expiresAt" < $1
                   AND ac."domain" IS NOT NULL
                   AND TRIM(ac."domain") <> ''
                   AND LOWER(TRIM(ac."domain")) NOT LIKE '__oneuptime_%'
                   AND ($2::text IS NULL OR LOWER(TRIM(ac."domain")) <> $2)
                   AND NOT EXISTS (
                       SELECT 1 FROM "StatusPageDomain" AS d
                       WHERE d."deletedAt" IS NULL
                         AND d."fullDomain" IS NOT NULL
                         AND LOWER(TRIM(d."fullDomain")) = LOWER(TRIM(ac."domain"))
                   )
                   AND NOT EXISTS (
                       SELECT 1 FROM "DashboardDomain" AS d
                       WHERE d."deletedAt" IS NULL
                         AND d."fullDomain" IS NOT NULL
                         AND LOWER(TRIM(d."fullDomain")) = LOWER(TRIM(ac."domain"))
                   )
                   AND NOT EXISTS (
                       SELECT 1 FROM "FormDomain" AS d
                       WHERE d."deletedAt" IS NULL
                         AND d."fullDomain" IS NOT NULL
                         AND LOWER(TRIM(d."fullDomain")) = LOWER(TRIM(ac."domain"))
                   )
                 ORDER BY ac."expiresAt" ASC, ac."_id" ASC
                 LIMIT $3
             )"#,
    )
    .bind(cutoff)
    .bind(primary_host.as_deref())
    .bind(EXPIRED_CERT_MAX_PER_RUN)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}
