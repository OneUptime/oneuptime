//! Production executors for AI, AI Chat, AI Insights, AutoRemediation,
//! InstanceHealth, ServerAlerts, Maintenance (HardDelete), Platform, Workflow,
//! Runbook, Runner, Certificates, and Integrations (13 domains, 68 core jobs).
//!
//! The `run_on_startup` jobs in these domains (`CredentialsAtRest:EncryptInPlace`,
//! `PresentedKeys:ProtectAtRest`, `ShownImages:RecordMissedDuringUpgrade`) execute purely
//! against local Postgres/env with zero outbound internet calls and finish in milliseconds
//! on an empty baseline database. (`CoreSSL:EnsurePrimaryHostCertificate`, which orders
//! `HOST`'s certificate, is `ou_domain_core`'s.) `InstanceUpdate:CheckForNewVersion` also runs
//! on startup, as Node's did: it asks GitHub (`LATEST_RELEASE_CHECK_URL`,
//! `SECURITY_ADVISORIES_CHECK_URL`) at most once in 12 hours, and not within 60
//! minutes of any try, unless `DISABLE_UPDATE_CHECK` is set (see
//! [`crate::update_check`]).

use crate::catalog::{
    DomainExecutorRegistry, DomainJobExecutor, JobDomain, JobExecutionResult, JobSpec,
};
use crate::cron::{CronExpression, HandlerError, WorkerJobContext};
use crate::execution::JobDeadline;
use crate::executors::ai_agent_status;
use crate::executors::code_fix_queue;
use crate::executors::platform_jobs;
use crate::executors::retention;
use crate::executors::runner_status;
use crate::executors::status_page_subscribers;
use crate::executors::support::{failed, ExecutorDeps};
use crate::executors::{finding_alerts, health_record, instance_capacity, served_certificate};
use crate::executors::{workspace_reaction_notes, workspace_summaries};
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_admin::ingress_certificates::strip_port;
use ou_crypto::{decrypt_with_rotation, encrypt, legacy_hash_bare, ENCRYPTED_VALUE_PREFIX};
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_tz::Tz;
use serde_json::{json, Map, Value};
use sqlx::Row;
use std::sync::Arc;
use uuid::Uuid;

const BATCH_LIMIT: i64 = 500;
const AI_AGENT_BRIDGE_OFFLINE_MINUTES: i64 = 5;
const WORKFLOW_TIMEOUT_MINUTES: i64 = 10;
const RUNBOOK_LOST_QUEUE_MINUTES: i64 = 10;
const RUNBOOK_STUCK_GRACE_MINUTES: i64 = 15;
const RUNBOOK_MAX_TIMEOUT_EXECUTIONS_PER_RUN: i64 = 100;
const RUNNER_JOB_CLAIMED_UNLEASED_GRACE_MINUTES: i64 = 10;
const EXPIRED_CERT_GRACE_DAYS: i64 = 30;
const EXPIRED_CERT_MAX_PER_RUN: i64 = 100;
const PROTECTED_AT_REST_MARKER: &str = "ProtectPresentedKeysAtRest";
const REPAIR_LOOKUP_HASHES_MARKER: &str = "RepairPresentedKeyLookupHashes";
const STORED_HASH_PREFIX: &str = "sha256$";
const STORED_HASH_SQL_PATTERN: &str = "^sha256\\$[0-9a-f]{64}$";
const RUNBOOK_STEP_INTERRUPTED_MESSAGE: &str = "This step stopped being tracked because the server running it restarted or stopped responding. It may have partially run — check the target system before running this runbook again.";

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
                platform_jobs::evaluate_clickhouse_pruning(&self.deps, &ctx.deadline).await?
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
            // Platform (includes 4 run_on_startup jobs — zero outbound HTTP on empty baseline!)
            "CredentialsAtRest:EncryptInPlace" => {
                super::credentials_at_rest::encrypt_credentials_at_rest(&self.deps, &ctx.deadline)
                    .await?
            }
            "PresentedKeys:ProtectAtRest" => {
                protect_presented_keys_at_rest(&self.deps, &ctx.deadline).await?
            }
            "ShownImages:RecordMissedDuringUpgrade" => {
                super::shown_images::record_missed_shown_images(&self.deps, &ctx.deadline).await?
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
                status_page_subscribers::flush_due_email_rollups(&self.deps, &ctx.deadline).await?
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

async fn self_heartbeat(deps: &ExecutorDeps, deadline: &JobDeadline) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let outcome = crate::self_heartbeat::send_self_heartbeat(deps, Utc::now()).await;
    Ok(u64::from(outcome.is_some()))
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
    let secret = deps.env.encryption_secret_or_default();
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
    ou_crypto::sha256_hex(input.as_bytes())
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

/// Removes expired `AcmeCertificate` rows unreferenced by any custom domain table
/// or the installation's primary `HOST`, leaving internal `__oneuptime_*` rows intact
/// (`GreenlockUtil.removeExpiredCertificatesNobodyOwns` + `CertificateOwners.getAll`).
async fn remove_expired_unowned_certificates(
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::find_job_spec;
    use crate::execution::{DeadlineReason, JobDeadline};
    use crate::test_helpers::seed_row;
    use ou_cache::LocalCacheBackend;
    use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
    use std::sync::Arc;
    use std::time::Duration;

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
    async fn pg_tokens_tool_import_bridge_agents_and_stranded_command_plan_parity() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let deps = test_deps(&pool);
        let now = Utc::now();
        let project_id = insert_project(&pool, "OpsParity", true, true).await?;

        // 1. RevokeMintedRepositoryTokens is refused here, and marks no token revoked: only
        //    GitLab revokes one (`ou_code_host::minted_tokens`, registered by the server).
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
        let refused = run_spec(&deps, "AIAgent:RevokeMintedRepositoryTokens").await;
        assert!(
            matches!(&refused, Err(HandlerError::Failed(message)) if message.contains("minted token executor")),
            "{refused:?}"
        );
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
        assert!(
            !expired_revoked,
            "no token is marked revoked without GitLab"
        );
        assert!(!active_revoked);

        // 2. ToolImport jobs are owned by `ou_domain_platform` (`RUN_BY_A_DOMAIN_CRATE`) and
        //    refused here if that crate's executor was not registered.
        for tool_import_job in [
            "ToolImport:SweepStaleToolImports",
            "ToolImport:RunToolImport",
        ] {
            let refused = run_spec(&deps, tool_import_job).await;
            assert!(
                matches!(&refused, Err(HandlerError::Failed(message)) if message.contains("ou_domain_platform::tool_import")),
                "{tool_import_job}: {refused:?}"
            );
        }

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

        Ok(())
    }

    #[tokio::test]
    async fn remove_expired_unowned_certificates_matches_case_insensitively_and_protects_host_and_internal_rows(
    ) -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let mut env = ou_config::EnvSource::new();
        env.set("HOST", "OneUptime.Example.COM:8443");
        let deps = test_deps(&pool).with_env(env);
        let now = Utc::now();
        let expired_40d = now - ChronoDuration::days(40);
        let expired_10d = now - ChronoDuration::days(10);
        let project_id = insert_project(&pool, "CertCleanup", false, false).await?;

        let status_page_id: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "StatusPage" (version, "projectId", name, slug)
               VALUES (1, $1, 'Status', 'status-cert-test') RETURNING "_id""#,
        )
        .bind(project_id)
        .fetch_one(&pool)
        .await?;
        let domain_id: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Domain" (version, "projectId", domain, slug, "domainVerificationText")
               VALUES (1, $1, 'example.org', 'example-org', 'verify-token') RETURNING "_id""#,
        )
        .bind(project_id)
        .fetch_one(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "StatusPageDomain"
               (version, "projectId", "statusPageId", "domainId", subdomain, "fullDomain", "cnameVerificationToken")
               VALUES (1, $1, $2, $3, 'status', 'STATUS.Example.Org', 'cname-tok')"#,
        )
        .bind(project_id)
        .bind(status_page_id)
        .bind(domain_id)
        .execute(&pool)
        .await?;

        let insert_cert = |domain: String, expires_at: DateTime<Utc>| {
            let pool = pool.clone();
            async move {
                sqlx::query_scalar::<_, Uuid>(
                    r#"INSERT INTO "AcmeCertificate"
                       (version, domain, certificate, "certificateKey", "issuedAt", "expiresAt")
                       VALUES (1, $1, 'cert', 'key', $2 - INTERVAL '90 days', $2) RETURNING "_id""#,
                )
                .bind(domain)
                .bind(expires_at)
                .fetch_one(&pool)
                .await
            }
        };

        // Must be kept:
        let owned_mixed_case = insert_cert("status.example.org".to_string(), expired_40d).await?;
        let primary_host_cert =
            insert_cert("oneuptime.example.com".to_string(), expired_40d).await?;
        let internal_account_key =
            insert_cert("__oneuptime_acme_account_key__".to_string(), expired_40d).await?;
        let within_grace = insert_cert("recent.example.net".to_string(), expired_10d).await?;
        // Must be deleted:
        let abandoned = insert_cert("abandoned.example.net".to_string(), expired_40d).await?;

        let result = run_spec(&deps, "Certificates:RemoveExpiredUnownedCertificates").await?;
        assert_eq!(result.records_processed, 1);

        for (id, should_exist, label) in [
            (owned_mixed_case, true, "case-insensitively owned domain"),
            (primary_host_cert, true, "primary HOST domain"),
            (internal_account_key, true, "internal __oneuptime_* row"),
            (within_grace, true, "expired < 30 days"),
            (abandoned, false, "genuinely abandoned expired > 30 days"),
        ] {
            let exists: bool = sqlx::query_scalar(
                r#"SELECT EXISTS(SELECT 1 FROM "AcmeCertificate" WHERE "_id" = $1)"#,
            )
            .bind(id)
            .fetch_one(&pool)
            .await?;
            assert_eq!(exists, should_exist, "{label}");
        }

        // Verify IPv6 bracketed HOST (HostAddressUtil.stripPort parity: "[2001:db8::1]:8443" -> "[2001:db8::1]").
        let mut ipv6_env = ou_config::EnvSource::new();
        ipv6_env.set("HOST", "[2001:db8::1]:8443");
        let ipv6_deps = test_deps(&pool).with_env(ipv6_env);
        let ipv6_cert = insert_cert("[2001:db8::1]".to_string(), expired_40d).await?;
        let ipv6_result =
            run_spec(&ipv6_deps, "Certificates:RemoveExpiredUnownedCertificates").await?;
        // Only the previously primary host (`oneuptime.example.com`) is now unowned; IPv6 host stays!
        assert_eq!(ipv6_result.records_processed, 1);
        let ipv6_exists: bool = sqlx::query_scalar(
            r#"SELECT EXISTS(SELECT 1 FROM "AcmeCertificate" WHERE "_id" = $1)"#,
        )
        .bind(ipv6_cert)
        .fetch_one(&pool)
        .await?;
        assert!(ipv6_exists, "bracketed IPv6 HOST certificate must be kept");

        Ok(())
    }

    #[tokio::test]
    async fn live_runbooks_workflows_presented_keys_and_domain_crate_refusals() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let deps = test_deps(&pool);
        let now = Utc::now();
        let project_id = insert_project(&pool, "PlatformSuite", false, false).await?;
        let pid_str = project_id.to_string();

        // 1. All domain-crate-owned jobs return explicit refusal errors when not overridden
        for job_name in [
            "AIChat:TimeoutStuckRuns",
            "AIAgent:SyncPullRequestStates",
            "AIAgent:FindPullRequestsToReviewInProduction",
            "AIAgent:ReportGitHubRunOutcomes",
            "AIAgent:VerifyFixesInProduction",
            "AI:EvaluateAdaptiveAutonomy",
            "AIInsight:ScanForInsights",
            "AutoRemediation:SettleStrandedSuggestions",
            "VideoCall:KeepVideoCallSignInsAlive",
        ] {
            let res = run_spec(&deps, job_name).await;
            assert!(
                res.is_err(),
                "{job_name} should refuse without domain crate"
            );
        }

        // 2. PresentedKeys:ProtectAtRest encrypts plaintext Probe.key, hashes ProjectSCIM.bearerToken,
        //    writes TelemetryIngestionKey.secretKeyHash, and repairs a poisoned lookup hash!
        let probe_id = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "Probe",
                json!({
                    "name": "PlainProbe",
                    "key": "plain-probe-secret-key",
                    "probeVersion": "1.0.0",
                    "isGlobalProbe": false,
                    "shouldAutoEnableProbeOnNewMonitors": false
                }),
            )
            .await?,
        )?;
        let scim_id = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "ProjectSCIM",
                json!({ "name": "Scim1", "bearerToken": "plain-scim-token" }),
            )
            .await?,
        )?;
        let tik_id = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "TelemetryIngestionKey",
                json!({
                    "name": "Ingest1",
                    "secretKey": "ABCD-1234",
                    "keyType": "All",
                    "isEnabled": true,
                    "allowedOrigins": []
                }),
            )
            .await?,
        )?;
        let tik_poison_id = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "TelemetryIngestionKey",
                json!({
                    "name": "IngestPoison",
                    "secretKey": encrypt("EFGH-5678", &deps.env.encryption_secret_or_default()),
                    "secretKeyHash": "bad-poisoned-hash",
                    "keyType": "All",
                    "isEnabled": true,
                    "allowedOrigins": []
                }),
            )
            .await?,
        )?;
        let pk_res = run_spec(&deps, "PresentedKeys:ProtectAtRest").await?;
        assert!(pk_res.records_processed >= 4);
        let enc_probe_key: String =
            sqlx::query_scalar(r#"SELECT "key" FROM "Probe" WHERE "_id" = $1"#)
                .bind(probe_id)
                .fetch_one(&pool)
                .await?;
        assert!(enc_probe_key.starts_with(ENCRYPTED_VALUE_PREFIX));
        let hashed_scim: String =
            sqlx::query_scalar(r#"SELECT "bearerToken" FROM "ProjectSCIM" WHERE "_id" = $1"#)
                .bind(scim_id)
                .fetch_one(&pool)
                .await?;
        assert!(hashed_scim.starts_with(STORED_HASH_PREFIX));
        let repaired_hash: Option<String> = sqlx::query_scalar(
            r#"SELECT "secretKeyHash" FROM "TelemetryIngestionKey" WHERE "_id" = $1"#,
        )
        .bind(tik_poison_id)
        .fetch_one(&pool)
        .await?;
        assert_ne!(repaired_hash.as_deref(), Some("bad-poisoned-hash"));
        let _ = tik_id;
        // Second run hits DataMigrations marker early-return
        let pk_res2 = run_spec(&deps, "PresentedKeys:ProtectAtRest").await?;
        assert_eq!(pk_res2.records_processed, 0);

        // 3. Workflow:TimeoutJobs marks Running WorkflowLog older than 10m as Timeout
        let wf_id = seed_row(
            &pool,
            &pid_str,
            "Workflow",
            json!({
                "name": "SlowWf",
                "graphRevision": 1,
                "isArchived": false,
                "isWebhookSigningSecretSet": false,
                "runAs": "System"
            }),
        )
        .await?;
        let wfl_id = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "WorkflowLog",
                json!({
                    "workflowId": wf_id,
                    "workflowStatus": "Running",
                    "logs": "started",
                    "startedAt": now - ChronoDuration::minutes(20),
                    "canRunAgain": false,
                    "isTestRun": false
                }),
            )
            .await?,
        )?;
        let wf_res = run_spec(&deps, "Workflow:TimeoutJobs").await?;
        assert_eq!(wf_res.records_processed, 1);
        let wfl_st: String =
            sqlx::query_scalar(r#"SELECT "workflowStatus" FROM "WorkflowLog" WHERE "_id" = $1"#)
                .bind(wfl_id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(wfl_st, "Timeout");

        // 4. Runbook:StartScheduledRuns: unplanned -> plans; due + missed Skip; due -> starts;
        //    due + active + RunAfter -> stamps scheduleQueuedRunAt; then drains waiting once active finishes!
        PgJobQueue::new(pool.clone()).ensure_schema().await?;
        let steps_json = json!([
            { "id": "step-1", "title": "Check Disk", "type": "script", "order": 1 }
        ]);
        let rb_unplanned = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "Runbook",
                json!({
                    "name": "UnplannedRB",
                    "isEnabled": true,
                    "isScheduleEnabled": true,
                    "scheduleCron": "*/5 * * * *",
                    "scheduleTimezone": "UTC",
                    "steps": steps_json
                }),
            )
            .await?,
        )?;
        let rb_due = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "Runbook",
                json!({
                    "name": "DueRB",
                    "isEnabled": true,
                    "isScheduleEnabled": true,
                    "scheduleCron": "*/5 * * * *",
                    "scheduleTimezone": "UTC",
                    "scheduleNextRunAt": now - ChronoDuration::minutes(1),
                    "scheduleOverlapPolicy": "RunAfter",
                    "steps": steps_json
                }),
            )
            .await?,
        )?;
        let rb_missed_skip = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "Runbook",
                json!({
                    "name": "MissedSkipRB",
                    "isEnabled": true,
                    "isScheduleEnabled": true,
                    "scheduleCron": "*/5 * * * *",
                    "scheduleNextRunAt": now - ChronoDuration::hours(2),
                    "scheduleMissedRunPolicy": "Skip",
                    "steps": steps_json
                }),
            )
            .await?,
        )?;
        let _ = (rb_unplanned, rb_missed_skip);
        let sched_res = run_spec(&deps, "Runbook:StartScheduledRuns").await?;
        assert!(sched_res.records_processed >= 2);

        // Make rb_due due again while its previous execution is still active -> stamps scheduleQueuedRunAt
        sqlx::query(r#"UPDATE "Runbook" SET "scheduleNextRunAt" = $2 WHERE "_id" = $1"#)
            .bind(rb_due)
            .bind(now - ChronoDuration::seconds(30))
            .execute(&pool)
            .await?;
        let _ = run_spec(&deps, "Runbook:StartScheduledRuns").await?;
        let queued_at: Option<DateTime<Utc>> =
            sqlx::query_scalar(r#"SELECT "scheduleQueuedRunAt" FROM "Runbook" WHERE "_id" = $1"#)
                .bind(rb_due)
                .fetch_one(&pool)
                .await?;
        assert!(queued_at.is_some());

        // Complete the active execution -> next StartScheduledRuns drains the waiting RunAfter run!
        sqlx::query(
            r#"UPDATE "RunbookExecution" SET "status" = 'Succeeded' WHERE "runbookId" = $1"#,
        )
        .bind(rb_due)
        .execute(&pool)
        .await?;
        let drain_res = run_spec(&deps, "Runbook:StartScheduledRuns").await?;
        assert_eq!(drain_res.records_processed, 1);

        // 5. Runbook:RequeueLostScheduledRuns: requeues once, and fails an over-limit lost run
        let lost_requeue = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "RunbookExecution",
                json!({
                    "runbookId": rb_due,
                    "runbookNameSnapshot": "DueRB",
                    "status": "Scheduled",
                    "requeueCount": 0,
                    "createdAt": now - ChronoDuration::minutes(20)
                }),
            )
            .await?,
        )?;
        let lost_fail = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "RunbookExecution",
                json!({
                    "runbookId": rb_due,
                    "runbookNameSnapshot": "DueRB",
                    "status": "Scheduled",
                    "requeueCount": 5,
                    "createdAt": now - ChronoDuration::hours(2)
                }),
            )
            .await?,
        )?;
        let req_res = run_spec(&deps, "Runbook:RequeueLostScheduledRuns").await?;
        assert_eq!(req_res.records_processed, 2);
        let fail_st: String =
            sqlx::query_scalar(r#"SELECT "status" FROM "RunbookExecution" WHERE "_id" = $1"#)
                .bind(lost_fail)
                .fetch_one(&pool)
                .await?;
        assert_eq!(fail_st, "Failed");
        let _ = lost_requeue;

        // 6. Runbook:TimeoutStuckExecutions: fails stuck execution, cancels its RunnerJob, and times out expired RunnerJobs
        let stuck_exec = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "RunbookExecution",
                json!({
                    "runbookId": rb_due,
                    "runbookNameSnapshot": "DueRB",
                    "status": "Running",
                    "requeueCount": 0,
                    "stuckAfter": now - ChronoDuration::minutes(5),
                    "stepExecutions": [
                        { "step": { "title": "Restart Nginx" }, "status": "Running" },
                        { "step": { "title": "Done Step" }, "status": "Succeeded" }
                    ]
                }),
            )
            .await?,
        )?;
        let linked_job = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "RunnerJob",
                json!({
                    "runbookExecutionId": stuck_exec,
                    "status": "Running",
                    "origin": "Runbook",
                    "runsOnGlobalRunner": true,
                    "script": "echo hi",
                    "stepId": "step-1",
                    "stepType": "script",
                    "timeoutInMs": 60000,
                    "claimDeadlineAt": now + ChronoDuration::minutes(5)
                }),
            )
            .await?,
        )?;
        let expired_job = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "RunnerJob",
                json!({
                    "status": "Pending",
                    "origin": "Runbook",
                    "runsOnGlobalRunner": true,
                    "script": "echo late",
                    "stepId": "step-2",
                    "stepType": "script",
                    "timeoutInMs": 60000,
                    "claimDeadlineAt": now - ChronoDuration::minutes(5)
                }),
            )
            .await?,
        )?;
        let to_res = run_spec(&deps, "Runbook:TimeoutStuckExecutions").await?;
        assert_eq!(to_res.records_processed, 2);
        let linked_st: String =
            sqlx::query_scalar(r#"SELECT "status" FROM "RunnerJob" WHERE "_id" = $1"#)
                .bind(linked_job)
                .fetch_one(&pool)
                .await?;
        let exp_job_st: String =
            sqlx::query_scalar(r#"SELECT "status" FROM "RunnerJob" WHERE "_id" = $1"#)
                .bind(expired_job)
                .fetch_one(&pool)
                .await?;
        assert_eq!(linked_st, "Cancelled");
        assert_eq!(exp_job_st, "TimedOut");

        // Undecryptable ciphertext in TelemetryIngestionKey exercises repair_target_lookup_hashes error path!
        let bad_key_id = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "TelemetryIngestionKey",
                json!({
                    "name": "BadEnc",
                    "secretKey": format!("{ENCRYPTED_VALUE_PREFIX}corrupted-not-decryptable"),
                    "secretKeyHash": "stale"
                }),
            )
            .await?,
        )?;
        let target_tik = PRESENTED_KEY_TARGETS
            .iter()
            .copied()
            .find(|t| t.table == "TelemetryIngestionKey");
        if let Some(t) = target_tik {
            let (_rep, had_err, cut) = repair_target_lookup_hashes(
                &pool,
                t,
                "test-secret",
                Some("old-secret"),
                &JobDeadline::none(),
            )
            .await;
            assert!(had_err);
            assert!(!cut);
        }
        let _ = bad_key_id;

        // Dropping ou_jobs before start_scheduled_runbook_execution triggers enqueue failure ->
        // marks the inserted RunbookExecution row Failed with RUNBOOK_RUN_NOT_QUEUED_REASON!
        sqlx::query(r#"DROP TABLE IF EXISTS "ou_jobs""#)
            .execute(&pool)
            .await?;
        assert!(
            !start_scheduled_runbook_execution(
                &pool,
                project_id,
                rb_due,
                "DueRB",
                None,
                json!({ "isCatchUp": true }),
                now,
            )
            .await?
        );
        let enq_ok = start_scheduled_runbook_execution(
            &pool,
            project_id,
            rb_due,
            "DueRB",
            Some(&steps_json),
            json!({ "isCatchUp": true }),
            now,
        )
        .await?;
        assert!(!enq_ok);
        let failed_not_queued: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "RunbookExecution"
               WHERE "runbookId" = $1 AND status = 'Failed' AND "failureReason" = $2"#,
        )
        .bind(rb_due)
        .bind(RUNBOOK_RUN_NOT_QUEUED_REASON)
        .fetch_one(&pool)
        .await?;
        assert_eq!(failed_not_queued, 1);

        // Passed deadline guard on helper functions + step failure & cron edge cases
        let expired_dl = JobDeadline::none();
        expired_dl.end(DeadlineReason::Timeout("expired".to_string()));
        assert_eq!(self_heartbeat(&deps, &expired_dl).await?, 0);
        assert_eq!(timeout_workflow_jobs(&deps, &expired_dl).await?, 0);
        assert_eq!(protect_presented_keys_at_rest(&deps, &expired_dl).await?, 0);
        assert_eq!(start_scheduled_runbooks(&deps, &expired_dl).await?, 0);
        assert_eq!(
            requeue_lost_scheduled_runbooks(&deps, &expired_dl).await?,
            0
        );
        assert_eq!(
            timeout_stuck_runbook_executions(&deps, &expired_dl).await?,
            0
        );
        assert_eq!(
            remove_expired_unowned_certificates(&deps, &expired_dl).await?,
            0
        );
        if let Some(t) = target_tik {
            assert!(
                protect_target_in_place(&pool, t, "sec", &expired_dl)
                    .await
                    .2
            );
            assert!(
                repair_target_lookup_hashes(&pool, t, "sec", None, &expired_dl)
                    .await
                    .2
            );
        }
        let (none_steps, def_reason) = fail_running_step_executions(None, now);
        assert!(none_steps.is_none() && def_reason.contains("stopped making progress"));
        let (_, untitled_reason) =
            fail_running_step_executions(Some(json!([{ "status": "Running" }, "non-object"])), now);
        assert!(untitled_reason.contains("stopped making progress"));
        let (_, named_reason) = fail_running_step_executions(
            Some(json!([{ "step": { "name": "Fallback Name" }, "status": "WaitingOnRunner" }])),
            now,
        );
        assert!(named_reason.contains("Fallback Name"));
        assert!(compute_next_runbook_run(None, None, now).is_none());
        assert!(compute_next_runbook_run(Some("   "), None, now).is_none());
        assert!(compute_next_runbook_run(Some("not-a-cron"), None, now).is_none());
        assert!(compute_next_runbook_run(Some("* * * * * *"), None, now).is_none());
        assert!(compute_next_runbook_run(Some("*/5 * * * *"), Some("Invalid/Zone"), now).is_some());
        assert!(
            compute_next_runbook_run(Some("*/5 * * * *"), Some("America/New_York"), now).is_some()
        );
        // build_step_executions_json edge cases (non-array, empty array, float/string/missing order)
        assert!(build_step_executions_json(Some(&json!({}))).is_none());
        assert!(build_step_executions_json(Some(&json!([]))).is_none());
        let ordered = build_step_executions_json(Some(&json!([
            { "id": "c", "order": 3.0 },
            { "id": "a", "order": "1" },
            { "id": "b" }
        ])))
        .ok_or("expected ordered steps")?;
        let arr = ordered.as_array().ok_or("expected array")?;
        assert_eq!(arr[0]["step"]["id"], "a");
        assert_eq!(arr[1]["step"]["id"], "b");
        assert_eq!(arr[2]["step"]["id"], "c");
        let _ = Duration::from_secs(1);

        Ok(())
    }

    #[tokio::test]
    async fn presented_keys_rotation_db_errors_and_runbook_stuck_lease_recovery() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let now = Utc::now();
        let project_id = insert_project(&pool, "KeyRotAndRunbooks", false, false).await?;
        let pid_str = project_id.to_string();

        // 1. Key rotation repair: TelemetryIngestionKey encrypted under PREVIOUS_ENCRYPTION_SECRET
        //    with stale hash, plus a second plaintext row and whitespace-only row.
        //    Also mark ProtectPresentedKeysAtRest already done so protect loop is skipped and ONLY
        //    repair_target_lookup_hashes runs, decrypting via `previous_secret` and writing new hash!
        let old_secret = "old-rotation-secret-1";
        let new_secret = "new-rotation-secret-2";
        let rotated_tik = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "TelemetryIngestionKey",
                json!({
                    "name": "RotatedKey",
                    "secretKey": encrypt("  ROT-KEY-99  ", old_secret),
                    "secretKeyHash": "outdated-hash",
                    "keyType": "All",
                    "isEnabled": true,
                    "allowedOrigins": []
                }),
            )
            .await?,
        )?;
        let plaintext_tik = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "TelemetryIngestionKey",
                json!({
                    "name": "PlainRepairKey",
                    "secretKey": "PLAIN-KEY-42",
                    "keyType": "All",
                    "isEnabled": true,
                    "allowedOrigins": []
                }),
            )
            .await?,
        )?;
        let blank_tik = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "TelemetryIngestionKey",
                json!({
                    "name": "WhitespaceKey",
                    "secretKey": "   ",
                    "keyType": "All",
                    "isEnabled": true,
                    "allowedOrigins": []
                }),
            )
            .await?,
        )?;
        let _ = (plaintext_tik, blank_tik);

        // Seed ProtectPresentedKeysAtRest marker only (not RepairPresentedKeyLookupHashes)
        record_data_migration_marker(&pool, PROTECTED_AT_REST_MARKER).await?;

        let mut rot_env = ou_config::EnvSource::new();
        rot_env.set("ENCRYPTION_SECRET", new_secret);
        rot_env.set("ENCRYPTION_SECRET_PREVIOUS", old_secret);
        let rot_deps = test_deps(&pool).with_env(rot_env);
        let repaired = protect_presented_keys_at_rest(&rot_deps, &JobDeadline::none()).await?;
        assert!(repaired >= 2);
        let updated_hash: Option<String> = sqlx::query_scalar(
            r#"SELECT "secretKeyHash" FROM "TelemetryIngestionKey" WHERE "_id" = $1"#,
        )
        .bind(rotated_tik)
        .fetch_one(&pool)
        .await?;
        assert_eq!(
            updated_hash.as_deref(),
            Some(legacy_hash_bare("rot-key-99", new_secret).as_str())
        );

        // repair_target_lookup_hashes on target without lookup_hash_column returns (0, false, false).
        let probe_target = PRESENTED_KEY_TARGETS
            .iter()
            .copied()
            .find(|t| t.table == "Probe")
            .ok_or("Probe target")?;
        assert_eq!(
            repair_target_lookup_hashes(
                &pool,
                probe_target,
                new_secret,
                None,
                &JobDeadline::none()
            )
            .await,
            (0, false, false)
        );

        // SQL error branches in protect_target_in_place & repair_target_lookup_hashes on unreachable pool.
        let bad_pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(100))
            .connect_lazy("postgres://postgres:postgres@127.0.0.1:1/postgres")?;
        let tik_target = PRESENTED_KEY_TARGETS
            .iter()
            .copied()
            .find(|t| t.table == "TelemetryIngestionKey")
            .ok_or("TelemetryIngestionKey target")?;
        let (w_err, had_err_p, cut_p) =
            protect_target_in_place(&bad_pool, tik_target, new_secret, &JobDeadline::none()).await;
        assert_eq!((w_err, had_err_p, cut_p), (0, true, false));
        let (r_err, had_err_r, cut_r) = repair_target_lookup_hashes(
            &bad_pool,
            tik_target,
            new_secret,
            None,
            &JobDeadline::none(),
        )
        .await;
        assert_eq!((r_err, had_err_r, cut_r), (0, true, false));

        // 2. Blocked project skips start_scheduled_runbook_execution cleanly.
        let blocked_project: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Project" (version, name, slug, "isBlocked")
               VALUES (1, 'BlockedProj', $1, TRUE) RETURNING "_id""#,
        )
        .bind(format!("blocked-{}", Uuid::new_v4().simple()))
        .fetch_one(&pool)
        .await?;
        let steps = json!([{ "id": "s1", "title": "Step One", "type": "script", "order": 1 }]);
        assert!(
            !start_scheduled_runbook_execution(
                &pool,
                blocked_project,
                Uuid::new_v4(),
                "BlockedRB",
                Some(&steps),
                json!({}),
                now,
            )
            .await?
        );

        // 3. Catch-up missed run (default policy, >5m late) sets triggerDetails.isCatchUp = true,
        //    and RunAfter waiting run stays queued while an active execution exists.
        PgJobQueue::new(pool.clone()).ensure_schema().await?;
        let rb_catchup = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "Runbook",
                json!({
                    "name": "CatchUpRB",
                    "isEnabled": true,
                    "isScheduleEnabled": true,
                    "scheduleCron": "*/5 * * * *",
                    "scheduleNextRunAt": now - ChronoDuration::minutes(30),
                    "scheduleMissedRunPolicy": "Run",
                    "scheduleOverlapPolicy": "Skip",
                    "steps": steps
                }),
            )
            .await?,
        )?;
        let deps = test_deps(&pool);
        let started = start_scheduled_runbooks(&deps, &JobDeadline::none()).await?;
        assert_eq!(started, 1);
        let catchup_details: Option<Value> = sqlx::query_scalar(
            r#"SELECT "triggerDetails" FROM "RunbookExecution" WHERE "runbookId" = $1 LIMIT 1"#,
        )
        .bind(rb_catchup)
        .fetch_one(&pool)
        .await?;
        assert_eq!(
            catchup_details
                .as_ref()
                .and_then(|v| v.get("isCatchUp"))
                .and_then(Value::as_bool),
            Some(true)
        );
        // Set scheduleQueuedRunAt while active execution still exists -> waiting drain skips it.
        sqlx::query(r#"UPDATE "Runbook" SET "scheduleQueuedRunAt" = $2 WHERE "_id" = $1"#)
            .bind(rb_catchup)
            .bind(now - ChronoDuration::minutes(2))
            .execute(&pool)
            .await?;
        assert_eq!(
            start_scheduled_runbooks(&deps, &JobDeadline::none()).await?,
            0
        );

        // 4. RequeueLostScheduledRuns fails a run older than 24h even with requeueCount = 0.
        let old_lost = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "RunbookExecution",
                json!({
                    "runbookId": rb_catchup,
                    "runbookNameSnapshot": "CatchUpRB",
                    "status": "Scheduled",
                    "requeueCount": 0,
                    "createdAt": now - ChronoDuration::hours(30)
                }),
            )
            .await?,
        )?;
        assert_eq!(
            requeue_lost_scheduled_runbooks(&deps, &JobDeadline::none()).await?,
            1
        );
        let old_lost_st: String =
            sqlx::query_scalar(r#"SELECT status FROM "RunbookExecution" WHERE "_id" = $1"#)
                .bind(old_lost)
                .fetch_one(&pool)
                .await?;
        assert_eq!(old_lost_st, "Failed");

        // 5. TimeoutStuckExecutions: WaitingOnRunner with stuckAfter IS NULL past grace cutoff,
        //    leaves WaitingForManualStep untouched, and times out Claimed (expired lease) &
        //    Running (NULL lease past grace) RunnerJobs!
        let stuck_no_deadline = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "RunbookExecution",
                json!({
                    "runbookId": rb_catchup,
                    "runbookNameSnapshot": "CatchUpRB",
                    "status": "WaitingOnRunner",
                    "updatedAt": now - ChronoDuration::minutes(30),
                    "stepExecutions": [
                        { "step": { "name": "Remote Step" }, "status": "WaitingOnRunner" }
                    ]
                }),
            )
            .await?,
        )?;
        let manual_wait = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "RunbookExecution",
                json!({
                    "runbookId": rb_catchup,
                    "runbookNameSnapshot": "CatchUpRB",
                    "status": "WaitingForManualStep",
                    "updatedAt": now - ChronoDuration::hours(2)
                }),
            )
            .await?,
        )?;
        let expired_lease_job = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "RunnerJob",
                json!({
                    "status": "Claimed",
                    "origin": "Runbook",
                    "runsOnGlobalRunner": true,
                    "script": "echo leased",
                    "stepId": "s-lease",
                    "stepType": "script",
                    "timeoutInMs": 60000,
                    "claimDeadlineAt": now + ChronoDuration::minutes(5),
                    "leaseExpiresAt": now - ChronoDuration::minutes(2)
                }),
            )
            .await?,
        )?;
        let unleased_running_job = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "RunnerJob",
                json!({
                    "status": "Running",
                    "origin": "Runbook",
                    "runsOnGlobalRunner": true,
                    "script": "echo unleased",
                    "stepId": "s-unleased",
                    "stepType": "script",
                    "timeoutInMs": 60000,
                    "claimDeadlineAt": now + ChronoDuration::minutes(5),
                    "startedAt": now - ChronoDuration::minutes(20)
                }),
            )
            .await?,
        )?;

        let timed_out = timeout_stuck_runbook_executions(&deps, &JobDeadline::none()).await?;
        assert_eq!(timed_out, 3);
        let stuck_st: String =
            sqlx::query_scalar(r#"SELECT status FROM "RunbookExecution" WHERE "_id" = $1"#)
                .bind(stuck_no_deadline)
                .fetch_one(&pool)
                .await?;
        let manual_st: String =
            sqlx::query_scalar(r#"SELECT status FROM "RunbookExecution" WHERE "_id" = $1"#)
                .bind(manual_wait)
                .fetch_one(&pool)
                .await?;
        let lease_err: Option<String> =
            sqlx::query_scalar(r#"SELECT "errorMessage" FROM "RunnerJob" WHERE "_id" = $1"#)
                .bind(expired_lease_job)
                .fetch_one(&pool)
                .await?;
        let unleased_st: String =
            sqlx::query_scalar(r#"SELECT status FROM "RunnerJob" WHERE "_id" = $1"#)
                .bind(unleased_running_job)
                .fetch_one(&pool)
                .await?;
        assert_eq!(stuck_st, "Failed");
        assert_eq!(manual_st, "WaitingForManualStep");
        assert_eq!(lease_err.as_deref(), Some("Runner job lease expired."));
        assert_eq!(unleased_st, "TimedOut");

        // 6. Exercise AiAndPlatformExecutor dispatch arms including unexpected job error.
        let unexpected_spec =
            find_job_spec("Probe:UpdateConnectionStatus", false).ok_or("Probe spec")?;
        let ctx = WorkerJobContext::new(
            unexpected_spec.name,
            unexpected_spec.queue,
            json!({}),
            JobDeadline::none(),
        );
        let unexpected_res = AiAndPlatformExecutor::new(deps.clone())
            .execute(unexpected_spec, &ctx)
            .await;
        assert!(matches!(unexpected_res, Err(HandlerError::Failed(_))));
        // SelfHeartbeat:Send live call (no self-heartbeat URL configured -> 0).
        let hb_res = run_spec(&deps, "SelfHeartbeat:Send").await?;
        assert_eq!(hb_res.records_processed, 0);

        // 7. DB-level error & CAS-rollback resilience under active tracing:
        //    (a) BEFORE UPDATE trigger on TelemetryIngestionKey causes protect_target_in_place and
        //        repair_target_lookup_hashes to hit update-failure paths and refuse to stamp markers;
        //    (b) BEFORE INSERT trigger on RunbookExecution causes start_scheduled_runbooks to fail
        //        before creating an execution and restore `scheduleNextRunAt` via CAS rollback;
        //    (c) BEFORE UPDATE trigger on RunnerJob causes timeout_stuck_runbook_executions to log
        //        cancel error without failing the whole sweep.
        async {
            // Re-run bad_pool error checks with tracing enabled so error log formatting runs.
            let _ = protect_target_in_place(&bad_pool, tik_target, new_secret, &JobDeadline::none())
                .await;
            let _ = repair_target_lookup_hashes(
                &bad_pool,
                tik_target,
                new_secret,
                None,
                &JobDeadline::none(),
            )
            .await;

            // Remove markers and insert a plaintext + undecryptable TelemetryIngestionKey;
            // attach a BEFORE UPDATE trigger to force UPDATE errors during ProtectAtRest!
            sqlx::query(r#"DELETE FROM "DataMigrations""#)
                .execute(&pool)
                .await?;
            let _ = seed_row(
                &pool,
                &pid_str,
                "TelemetryIngestionKey",
                json!({
                    "name": "TriggerBlockedPlain",
                    "secretKey": "PLAIN-TRIGGER-1",
                    "keyType": "All",
                    "isEnabled": true,
                    "allowedOrigins": []
                }),
            )
            .await?;
            let _ = seed_row(
                &pool,
                &pid_str,
                "TelemetryIngestionKey",
                json!({
                    "name": "TriggerCorruptEnc",
                    "secretKey": format!("{ENCRYPTED_VALUE_PREFIX}corrupt-blob"),
                    "secretKeyHash": "stale",
                    "keyType": "All",
                    "isEnabled": true,
                    "allowedOrigins": []
                }),
            )
            .await?;
            sqlx::query(
                r#"CREATE OR REPLACE FUNCTION fail_tik_update() RETURNS trigger AS $$
                   BEGIN RAISE EXCEPTION 'forced tik update error'; END;
                   $$ LANGUAGE plpgsql"#,
            )
            .execute(&pool)
            .await?;
            sqlx::query(
                r#"CREATE TRIGGER trig_fail_tik_update
                   BEFORE UPDATE ON "TelemetryIngestionKey"
                   FOR EACH ROW EXECUTE FUNCTION fail_tik_update()"#,
            )
            .execute(&pool)
            .await?;
            let _ = protect_presented_keys_at_rest(&deps, &JobDeadline::none()).await?;
            // Neither marker may be stamped when errors occurred!
            assert!(!has_data_migration_marker(&pool, PROTECTED_AT_REST_MARKER).await?);
            assert!(!has_data_migration_marker(&pool, REPAIR_LOOKUP_HASHES_MARKER).await?);
            sqlx::query(r#"DROP TRIGGER trig_fail_tik_update ON "TelemetryIngestionKey""#)
                .execute(&pool)
                .await?;

            // Force RunbookExecution INSERT error -> start_scheduled_runbooks rolls back scheduleNextRunAt!
            let cas_due = now - ChronoDuration::minutes(2);
            let rb_cas = Uuid::parse_str(
                &seed_row(
                    &pool,
                    &pid_str,
                    "Runbook",
                    json!({
                        "name": "CasRollbackRB",
                        "isEnabled": true,
                        "isScheduleEnabled": true,
                        "scheduleCron": "*/5 * * * *",
                        "scheduleNextRunAt": cas_due,
                        "steps": steps
                    }),
                )
                .await?,
            )?;
            sqlx::query(
                r#"CREATE OR REPLACE FUNCTION fail_rbe_insert() RETURNS trigger AS $$
                   BEGIN RAISE EXCEPTION 'forced rbe insert error'; END;
                   $$ LANGUAGE plpgsql"#,
            )
            .execute(&pool)
            .await?;
            sqlx::query(
                r#"CREATE TRIGGER trig_fail_rbe_insert
                   BEFORE INSERT ON "RunbookExecution"
                   FOR EACH ROW EXECUTE FUNCTION fail_rbe_insert()"#,
            )
            .execute(&pool)
            .await?;
            let cas_started = start_scheduled_runbooks(&deps, &JobDeadline::none()).await?;
            assert_eq!(cas_started, 0);
            let restored_due: Option<DateTime<Utc>> = sqlx::query_scalar(
                r#"SELECT "scheduleNextRunAt" FROM "Runbook" WHERE "_id" = $1"#,
            )
            .bind(rb_cas)
            .fetch_one(&pool)
            .await?;
            assert_eq!(
                restored_due.map(|t| t.timestamp()),
                Some(cas_due.timestamp()),
                "start_scheduled_runbooks must restore scheduleNextRunAt on insert failure"
            );
            sqlx::query(r#"DROP TRIGGER trig_fail_rbe_insert ON "RunbookExecution""#)
                .execute(&pool)
                .await?;

            // Force RunnerJob UPDATE error during timeout_stuck_runbook_executions cancel path
            let stuck_cancel_err = Uuid::parse_str(
                &seed_row(
                    &pool,
                    &pid_str,
                    "RunbookExecution",
                    json!({
                        "runbookId": rb_cas,
                        "runbookNameSnapshot": "CasRollbackRB",
                        "status": "Running",
                        "stuckAfter": now - ChronoDuration::minutes(5)
                    }),
                )
                .await?,
            )?;
            let _ = seed_row(
                &pool,
                &pid_str,
                "RunnerJob",
                json!({
                    "runbookExecutionId": stuck_cancel_err,
                    "status": "Running",
                    "origin": "Runbook",
                    "runsOnGlobalRunner": true,
                    "script": "echo err",
                    "stepId": "s-err",
                    "stepType": "script",
                    "timeoutInMs": 60000,
                    "claimDeadlineAt": now + ChronoDuration::minutes(5)
                }),
            )
            .await?;
            sqlx::query(
                r#"CREATE OR REPLACE FUNCTION fail_rj_update() RETURNS trigger AS $$
                   BEGIN RAISE EXCEPTION 'forced rj update error'; END;
                   $$ LANGUAGE plpgsql"#,
            )
            .execute(&pool)
            .await?;
            sqlx::query(
                r#"CREATE TRIGGER trig_fail_rj_update
                   BEFORE UPDATE ON "RunnerJob"
                   FOR EACH ROW EXECUTE FUNCTION fail_rj_update()"#,
            )
            .execute(&pool)
            .await?;
            // First UPDATE (cancel RunnerJob) fails and logs; final UPDATE (timeout RunnerJob) propagates Err.
            let _ = timeout_stuck_runbook_executions(&deps, &JobDeadline::none()).await;
            sqlx::query(r#"DROP TRIGGER trig_fail_rj_update ON "RunnerJob""#)
                .execute(&pool)
                .await?;

            // Force enqueue failure in start_scheduled_runbook_execution!
            sqlx::query(r#"DROP TABLE IF EXISTS "ou_jobs""#)
                .execute(&pool)
                .await?;
            assert!(
                !start_scheduled_runbook_execution(
                    &pool,
                    project_id,
                    rb_cas,
                    "CasRollbackRB",
                    Some(&steps),
                    json!({}),
                    now,
                )
                .await?
            );

            // 8. Multi-page (> BATCH_LIMIT = 500) keyset pagination in BOTH
            //    `protect_target_in_place` and `repair_target_lookup_hashes`!
            sqlx::query(
                r#"INSERT INTO "TelemetryIngestionKey"
                   ("_id", "createdAt", "updatedAt", version, "projectId", name, "secretKey", "keyType", "isEnabled")
                   SELECT gen_random_uuid(), NOW(), NOW(), 1, $1,
                          'PagKey-' || g::text, 'PAG-SECRET-' || g::text, 'All', TRUE
                   FROM generate_series(1, 505) AS g"#,
            )
            .bind(project_id)
            .execute(&pool)
            .await?;
            let (prot_written, prot_err, prot_cut) = protect_target_in_place(
                &pool,
                tik_target,
                new_secret,
                &JobDeadline::none(),
            )
            .await;
            assert!(prot_written >= 505);
            assert!(!prot_err && !prot_cut);
            // Poison hashes on all 505 rows so repair_target_lookup_hashes pages across >500 rows too!
            sqlx::query(
                r#"UPDATE "TelemetryIngestionKey" SET "secretKeyHash" = 'poison'
                   WHERE "projectId" = $1 AND name LIKE 'PagKey-%'"#,
            )
            .bind(project_id)
            .execute(&pool)
            .await?;
            let (rep_written, _rep_err, rep_cut) = repair_target_lookup_hashes(
                &pool,
                tik_target,
                new_secret,
                Some(old_secret),
                &JobDeadline::none(),
            )
            .await;
            assert!(rep_written >= 505);
            assert!(!rep_cut);

            Ok::<(), Box<dyn std::error::Error>>(())
        }
        .await?;

        Ok(())
    }
}
