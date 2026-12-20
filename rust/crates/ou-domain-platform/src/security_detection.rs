//! Security Detection, SIEM Connectors, Threat Intel, Hunts, Watchlists,
//! Entity Risk Decay, Security Case Operations, and Blocklist Feed Health
//! worker engines (`#14474` & `#14475`). Many still read settings Node's rows
//! do not have or do less than Node's jobs did: `ou_workers::not_ported` names
//! those jobs with what is missing (#14511), and the server neither schedules
//! nor runs those it says are not run.
//!
//! Registered over the stubs in `ou-workers/src/executors/{domain_sweeps,domain_jobs}.rs`:
//! - `DetectionRules:EvaluateDetectionRules` & `EvaluateRealTime` (`#14474` Finding 1)
//! - `SecurityEvents:PollSecurityEventConnections`, `RunSecurityEventConnection`
//!   (`crate::security_connections`)
//! - `SecurityEvents:ScanLogsForSecurityEvents`, `ScanTelemetryForSecurityEvents`,
//!   `ForwardSecurityEvents` (`#14474` Finding 3)
//! - `ThreatIntel:PollThreatIntelFeeds`, `MatchThreatIntelIndicators` (`#14474` Finding 4)
//! - `SecurityHunts:RunScheduledHunts` (`crate::security_hunts::scheduler`), `SendNotification`
//!   (`crate::security_hunts::notifications`)
//! - `SecurityWatchlists:ReadListsFromUrls`, `RemoveExpiredValues` (`#14474` Finding 6)
//! - `SecurityEntityRisk:Refresh`, `RecomputeProject` (`#14474` Finding 7)
//! - `SecurityCases:ReviewAiHolds`, `WorkCasesWithAi`, `CheckResponseTargets`
//!   (`security_case_targets`), `SendAiWeeklyDigest`, `SendNotification` (`security_case_notifications`),
//!   `CloseSourceAlerts` (`#14475` Findings 5, 6, 7); `FollowLinkedPullRequests` is
//!   [`crate::security_case_pull_request_follower`]'s
//! - `SecurityBlocklist:CheckFeedsAreRead` (`security_blocklist_feed_health`), `PurgeFeedFetches`
//!   (`#14475` Finding 7)

use crate::live_data_source::resolve_and_validate_url;
use crate::security_connections::SecurityConnections;
use async_trait::async_trait;
use axum::http::{header, HeaderMap, HeaderValue, Method};
use chrono::{DateTime, Duration, Utc};
use ou_ai::ProjectLlm;
use ou_http_kit::client::{send_pinned_request_direct, RetryConfig};
use ou_http_kit::ssrf::{AllowlistEntry, SsrfPolicy};
use ou_security_connectors::redaction::short_error_text;
use ou_workers::catalog::{DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::ExecutorDeps;
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration as StdDuration;
use uuid::Uuid;

// ============================================================================
// 1. Detection Rules Engine (#14474 Finding 1)
// ============================================================================

pub use crate::detection_rule_evaluator::real_time::{
    evaluate_real_time, evaluate_real_time_with_ai,
};
pub use crate::detection_rule_evaluator::{
    evaluate_due_detection_rules, evaluate_due_detection_rules_with_ai, DetectionEvalSummary,
};

// ============================================================================
// 2. Connected security products (`crate::security_connections`), the log and telemetry scans
// (`crate::security_log_scan`, `crate::security_telemetry_scan`) and SIEM forwarding
// (`crate::security_event_forward`) (#14474 Finding 3)
// ============================================================================

// ============================================================================
// 3. Threat intel: `crate::threat_intel::poller` polls the feeds and `crate::threat_intel::matcher`
// matches their indicators.
// ============================================================================

// ============================================================================
// 4. Scheduled Security Hunts: `crate::security_hunts::scheduler`
// ============================================================================

// ============================================================================
// 5. Security Watchlists URL Import & Expiry (#14474 Finding 6)
// ============================================================================

/// Deletes expired `"SecurityWatchlistItem"` rows and refreshes `valueCount` on
/// every affected `"SecurityWatchlist"`.
pub async fn remove_expired_watchlist_values(
    pool: &PgPool,
    now: DateTime<Utc>,
) -> Result<u64, String> {
    let deleted_wls: Vec<Uuid> = sqlx::query_scalar(
        r#"DELETE FROM "SecurityWatchlistItem"
           WHERE "expiresAt" IS NOT NULL AND "expiresAt" <= $1
           RETURNING "securityWatchlistId""#,
    )
    .bind(now)
    .fetch_all(pool)
    .await
    .map_err(|err| format!("Failed to delete expired watchlist items: {err}"))?;

    let unique_wls: BTreeSet<Uuid> = deleted_wls.iter().copied().collect();
    for wl_id in unique_wls {
        let count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*)::bigint FROM "SecurityWatchlistItem"
               WHERE "securityWatchlistId" = $1 AND "deletedAt" IS NULL
                 AND ("expiresAt" IS NULL OR "expiresAt" > $2)"#,
        )
        .bind(wl_id)
        .bind(now)
        .fetch_one(pool)
        .await
        .unwrap_or(0);
        let _ = sqlx::query(
            r#"UPDATE "SecurityWatchlist" SET "valueCount" = $2, "updatedAt" = NOW() WHERE "_id" = $1"#,
        )
        .bind(wl_id)
        .bind(count as i32)
        .execute(pool)
        .await;
    }
    Ok(deleted_wls.len() as u64)
}

// ============================================================================
// 6. Entity Risk Recompute & Decay (#14474 Finding 7)
// ============================================================================

// ============================================================================
// 7. Security Case Operational Jobs & Firewall Feed Health (#14475 Findings 5, 6, 7)
// ============================================================================

/// Releases expired AI holds (`aiHoldOutcome = 'Holding' AND aiHoldUntil <= now`),
/// explicitly setting `aiHoldOutcome = 'TimeRanOut'` (fixing `COALESCE` bug that
/// left `'Holding'` stuck forever!), setting `aiHoldEndedAt = now`, writing a case
/// timeline entry, and resuming held playbooks.
pub async fn review_expired_ai_holds(pool: &PgPool, now: DateTime<Utc>) -> Result<u64, String> {
    let rows = sqlx::query(
        r#"UPDATE "SecurityCase"
           SET "aiHoldOutcome" = 'TimeRanOut',
               "aiHoldEndedAt" = $1,
               "aiResponseState" = 'HandedToPeople',
               "aiHandOffReason" = COALESCE("aiHandOffReason", 'AI hold time ran out before completion.'),
               "updatedAt" = NOW()
           WHERE "deletedAt" IS NULL
             AND "aiHoldOutcome" = 'Holding'
             AND "aiHoldUntil" IS NOT NULL
             AND "aiHoldUntil" <= $1
           RETURNING "_id", "projectId""#,
    )
    .bind(now)
    .fetch_all(pool)
    .await
    .map_err(|err| format!("Failed to release expired AI holds: {err}"))?;

    for r in &rows {
        let case_id: Uuid = r.try_get("_id").map_err(|e| e.to_string())?;
        let project_id: Uuid = r.try_get("projectId").map_err(|e| e.to_string())?;
        let _ = insert_case_feed_entry(
            pool,
            project_id,
            case_id,
            "AI hold window expired (`TimeRanOut`); case handed to responders.",
            "AiHoldEnded",
            now,
        )
        .await;
    }

    Ok(rows.len() as u64)
}

/// Deterministic security notification recipient resolver (`who_can_read_security_cases`),
/// replacing `LIMIT 25` random `TeamMember` queries (`#14475` Finding 7).
///
/// Returns distinct `(user_id, email)` pairs ordered deterministically by `user_id ASC`
/// for accepted project team members who hold a Security / Owner / Admin permission
/// on `project_id`.
pub async fn who_can_read_security_cases(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Vec<(Uuid, String)>, String> {
    let rows = sqlx::query(
        r#"SELECT DISTINCT u."_id", u."email"
           FROM "TeamMember" tm
           JOIN "User" u ON u."_id" = tm."userId" AND u."deletedAt" IS NULL
           JOIN "TeamPermission" tp ON tp."teamId" = tm."teamId" AND tp."deletedAt" IS NULL
           WHERE tm."projectId" = $1
             AND tm."deletedAt" IS NULL
             AND COALESCE(tm."hasAcceptedInvitation", false) = true
             AND COALESCE(tp."isBlockPermission", false) = false
             AND tp."permission" IN (
                 'ProjectOwner', 'ProjectAdmin', 'ProjectMember',
                 'ReadSecurityCase', 'EditSecurityCase', 'CreateSecurityCase',
                 'ReadAllProjectResources', 'EditAllProjectResources'
             )
             AND u."email" IS NOT NULL
             AND trim(u."email") != ''
           ORDER BY u."_id" ASC"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|err| format!("Failed to resolve security notification recipients: {err}"))?;

    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let uid: Uuid = r.try_get("_id").map_err(|e| e.to_string())?;
        let email: String = r.try_get("email").unwrap_or_default();
        if !email.trim().is_empty() {
            out.push((uid, email));
        }
    }
    Ok(out)
}

/// Deletes expired `"SecurityBlocklistFeedFetch"` rows (older than 30 days)
/// in batches of 5,000 until zero expired rows remain (`#14475` Finding 7).
pub async fn purge_expired_feed_fetches(pool: &PgPool, now: DateTime<Utc>) -> Result<u64, String> {
    let cutoff = now - Duration::days(30);
    let mut total_deleted = 0u64;
    loop {
        let res = sqlx::query(
            r#"DELETE FROM "SecurityBlocklistFeedFetch"
               WHERE "_id" IN (
                   SELECT "_id" FROM "SecurityBlocklistFeedFetch"
                   WHERE "fetchedAt" < $1
                   LIMIT 5000
               )"#,
        )
        .bind(cutoff)
        .execute(pool)
        .await
        .map_err(|err| format!("Failed purging SecurityBlocklistFeedFetch batch: {err}"))?;
        let batch = res.rows_affected();
        total_deleted = total_deleted.saturating_add(batch);
        if batch < 5000 {
            break;
        }
    }
    Ok(total_deleted)
}

// ============================================================================
// Shared SecurityCase / SecurityDetection / HTTP Helpers
// ============================================================================

async fn insert_case_feed_entry(
    pool: &PgPool,
    project_id: Uuid,
    case_id: Uuid,
    markdown: &str,
    event_type: &str,
    at: DateTime<Utc>,
) -> Result<(), String> {
    sqlx::query(
        r#"INSERT INTO "SecurityCaseFeed" (
               "_id", "projectId", "securityCaseId", "feedInfoInMarkdown",
               "securityCaseFeedEventType", "displayColor", "postedAt",
               "version", "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES ($1, $2, $3, $4, $5, '#3b82f6', $6, 1, 'System', $6, $6)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(case_id)
    .bind(markdown)
    .bind(event_type)
    .bind(at)
    .execute(pool)
    .await
    .map_err(|err| format!("Failed to insert SecurityCaseFeed: {err}"))?;
    Ok(())
}

pub(crate) async fn http_get_text(
    policy: &SsrfPolicy,
    url: &str,
    auth_header: Option<&str>,
) -> Result<String, String> {
    let (_parsed, ips) = resolve_and_validate_url(url, policy)
        .await
        .map_err(|err| format!("Blocked or invalid URL `{url}`: {err}"))?;
    let mut headers = HeaderMap::new();
    headers.insert(
        header::ACCEPT,
        HeaderValue::from_static("application/json, text/plain, */*"),
    );
    if let Some(auth) = auth_header {
        if let Ok(hv) = HeaderValue::from_str(auth) {
            headers.insert(header::AUTHORIZATION, hv);
        }
    }
    let retry = RetryConfig {
        max_attempts: 2,
        request_timeout: StdDuration::from_secs(15),
        max_response_bytes: 5 * 1024 * 1024,
        ..RetryConfig::default()
    };
    let resp = send_pinned_request_direct(policy, &retry, Method::GET, url, ips, headers, None)
        .await
        .map_err(|err| format!("HTTP GET `{url}` failed: {err}"))?;
    if !resp.status.is_success() {
        return Err(format!("HTTP {} fetching `{url}`", resp.status.as_u16()));
    }
    Ok(String::from_utf8_lossy(&resp.body).into_owned())
}

/// Builds the default SSRF policy for worker outbound HTTP calls.
pub fn default_ssrf_policy(deps: &ExecutorDeps) -> SsrfPolicy {
    let mut warnings = Vec::new();
    let block_private = deps.env.parse_switch(
        "DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES",
        deps.billing_enabled,
        false,
        &mut warnings,
    );
    let allowlist = deps
        .env
        .get_non_empty("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST")
        .map(|raw| {
            raw.split([',', '\n', ';'])
                .filter_map(AllowlistEntry::parse)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    SsrfPolicy {
        allow_private_networks: !block_private,
        allowlist,
        ..SsrfPolicy::default()
    }
}

fn payload_uuid(ctx: &WorkerJobContext, key: &str) -> Option<Uuid> {
    ctx.payload
        .get(key)
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s.trim()).ok())
}

// ============================================================================
// Worker Executor
// ============================================================================

/// `DomainJobExecutor` for SIEM Detection, Threat Intel, Hunts, Watchlists,
/// Entity Risk, Security Cases ops, and Firewall Feed health (`#14474`, `#14475`).
pub struct SecurityDetectionAndOpsExecutor {
    deps: ExecutorDeps,
    project_llm: Option<Arc<dyn ProjectLlm>>,
}

impl std::fmt::Debug for SecurityDetectionAndOpsExecutor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecurityDetectionAndOpsExecutor")
            .field("deps", &self.deps)
            .field("has_project_llm", &self.project_llm.is_some())
            .finish()
    }
}

impl SecurityDetectionAndOpsExecutor {
    /// Creates a new SIEM detection and security-case ops executor.
    pub fn new(deps: ExecutorDeps) -> Self {
        Self {
            deps,
            project_llm: None,
        }
    }

    /// Attaches the project AI service used to gate automatic security case triage.
    #[must_use]
    pub fn with_project_llm(mut self, project_llm: Arc<dyn ProjectLlm>) -> Self {
        self.project_llm = Some(project_llm);
        self
    }
}

impl SecurityDetectionAndOpsExecutor {
    async fn execute_detection_and_event_job(
        &self,
        name: &str,
        ctx: &WorkerJobContext,
        now: DateTime<Utc>,
        policy: &SsrfPolicy,
    ) -> Result<JobExecutionResult, HandlerError> {
        match name {
            "DetectionRules:EvaluateDetectionRules" => {
                // Rules are started while a minute of the job's time is left; a rule left over
                // is due next minute and resumes from its own last run.
                let budget = ctx
                    .deadline
                    .remaining_ms(now)
                    .map_or(StdDuration::from_secs(9 * 60), StdDuration::from_millis)
                    .saturating_sub(StdDuration::from_secs(60));
                let s = evaluate_due_detection_rules_with_ai(
                    &self.deps,
                    self.project_llm.as_deref(),
                    now,
                    budget,
                )
                .await
                .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: s.rules_evaluated,
                    summary: format!(
                        "Evaluated {}/{} detection rules ({} failed): {} groups matched, {} alerts and {} incidents opened, {} Detection Findings written, {} cases opened",
                        s.rules_evaluated,
                        s.rules_checked,
                        s.rules_failed,
                        s.detections_created,
                        s.alerts_created,
                        s.incidents_created,
                        s.findings_written,
                        s.cases_opened
                    ),
                })
            }
            "DetectionRules:EvaluateRealTime" => {
                let job = serde_json::from_value(ctx.payload.clone()).map_err(|error| {
                    HandlerError::Failed(format!("The events to judge could not be read: {error}"))
                })?;
                let budget = ctx
                    .deadline
                    .remaining_ms(now)
                    .map_or(StdDuration::from_secs(4 * 60), StdDuration::from_millis);
                let s = evaluate_real_time_with_ai(
                    &self.deps,
                    self.project_llm.as_deref(),
                    &job,
                    budget,
                )
                .await
                .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: s.detections_created,
                    summary: format!(
                        "Judged {} events with {} real-time rules ({} failed): {} groups matched, {} alerts, {} incidents, {} findings, {} cases",
                        job.events.len(),
                        s.rules_checked,
                        s.rules_failed,
                        s.detections_created,
                        s.alerts_created,
                        s.incidents_created,
                        s.findings_written,
                        s.cases_opened
                    ),
                })
            }
            "SecurityEvents:PollSecurityEventConnections" => {
                let tick = SecurityConnections::new(self.deps.clone())
                    .enqueue_due_connections()
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: tick.queued,
                    summary: format!(
                        "Queued {} polls of security event connections ({} still running, {} could not be queued, {} given up on)",
                        tick.queued, tick.busy, tick.failed, tick.expired
                    ),
                })
            }
            "SecurityEvents:RunSecurityEventConnection" => {
                let run_id = payload_uuid(ctx, "runId").ok_or_else(|| {
                    HandlerError::Failed(
                        "A valid security event connection operation ID is required.".to_string(),
                    )
                })?;
                let connections = SecurityConnections::new(self.deps.clone());
                if let Err(error) = connections.execute_run(run_id).await {
                    // What a run meets is written on it; this is what kept it from being read or
                    // locked. With no try left, its row says so, or it would look queued until it
                    // is given up on.
                    if ctx.is_last_attempt() {
                        let why = short_error_text(&error);
                        if let Err(error) = connections.mark_run_failed(run_id, &why).await {
                            tracing::error!(%run_id, error = %error, "RunSecurityEventConnection: the job's failure could not be written on its run");
                        }
                    }
                    return Err(HandlerError::Failed(error));
                }
                Ok(JobExecutionResult {
                    records_processed: 1,
                    summary: format!("Carried out the security event connection run {run_id}"),
                })
            }
            "SecurityEvents:ScanLogsForSecurityEvents" => {
                // A scan stops while a minute of the job's time is left; the next goes on from
                // where it got to.
                let budget = ctx
                    .deadline
                    .remaining_ms(now)
                    .map_or(StdDuration::from_secs(9 * 60), StdDuration::from_millis)
                    .saturating_sub(StdDuration::from_secs(60));
                let s = crate::security_log_scan::scan_logs_for_security_events(&self.deps, budget)
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: s.events_found,
                    summary: format!(
                        "Scanned {} log sources ({} failed): read {} candidate lines, stored {} security events, opened {} cases",
                        s.sources_scanned, s.sources_failed, s.logs_read, s.events_found, s.cases_opened
                    ),
                })
            }
            "SecurityEvents:ScanTelemetryForSecurityEvents" => {
                // As the log scan: the next goes on from where this one got to.
                let budget = ctx
                    .deadline
                    .remaining_ms(now)
                    .map_or(StdDuration::from_secs(9 * 60), StdDuration::from_millis)
                    .saturating_sub(StdDuration::from_secs(60));
                let s = crate::security_telemetry_scan::scan_telemetry_for_security_events(
                    &self.deps, budget,
                )
                .await
                .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: s.events_found,
                    summary: format!(
                        "Scanned {} telemetry sources ({} failed): read {} records, stored {} security events",
                        s.sources_scanned, s.sources_failed, s.records_read, s.events_found
                    ),
                })
            }
            "SecurityEvents:ForwardSecurityEvents" => {
                // As the scans: the next run goes on from where this one got to.
                let budget = ctx
                    .deadline
                    .remaining_ms(now)
                    .map_or(StdDuration::from_secs(9 * 60), StdDuration::from_millis)
                    .saturating_sub(StdDuration::from_secs(60));
                let s = crate::security_event_forward::forward_security_events(
                    &self.deps,
                    &crate::security_event_forward::send::LiveDestinationTransport {
                        policy: policy.clone(),
                    },
                    budget,
                )
                .await
                .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: s.sent,
                    summary: format!(
                        "Sent {} security events to {} destinations ({} stopped early): {} refused for good",
                        s.sent, s.destinations, s.failed, s.rejected
                    ),
                })
            }
            other => Err(HandlerError::Failed(format!(
                "SecurityDetectionAndOpsExecutor does not handle `{other}`"
            ))),
        }
    }

    async fn execute_intel_hunt_watchlist_job(
        &self,
        name: &str,
        ctx: &WorkerJobContext,
        now: DateTime<Utc>,
    ) -> Result<JobExecutionResult, HandlerError> {
        match name {
            "ThreatIntel:PollThreatIntelFeeds" => {
                // Feeds are polled while a minute of the job's time is left; a feed left over is
                // still due next minute and goes on from its own cursor.
                let budget = ctx
                    .deadline
                    .remaining_ms(now)
                    .map_or(StdDuration::from_secs(9 * 60), StdDuration::from_millis)
                    .saturating_sub(StdDuration::from_secs(60));
                let pass = crate::threat_intel::poller::ThreatIntelPolls::new(self.deps.clone())
                    .poll_due_feeds(now, budget)
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: pass.polled,
                    summary: format!(
                        "Polled {} threat intel feeds in {} projects: {} could not be polled, {} were left for the next minute",
                        pass.polled, pass.projects, pass.failed, pass.left
                    ),
                })
            }
            "ThreatIntel:MatchThreatIntelIndicators" => {
                // Feeds are checked while a minute of the job's time is left; a feed left over is
                // checked next minute.
                let budget = ctx
                    .deadline
                    .remaining_ms(now)
                    .map_or(StdDuration::from_secs(4 * 60), StdDuration::from_millis)
                    .saturating_sub(StdDuration::from_secs(60));
                let (projects, feeds, result) =
                    crate::threat_intel::matcher::ThreatIntelMatches::new(self.deps.clone())
                        .match_due_feeds(budget)
                        .await
                        .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: result.total_matches,
                    summary: format!(
                        "Checked {feeds} threat intel feeds of {projects} projects: {} indicator values matched {} security events",
                        result.matched_indicators, result.total_matches
                    ),
                })
            }
            "SecurityHunts:RunScheduledHunts" => {
                // Hunts are started while a minute of the job's time is left; a hunt left over
                // is still due next minute.
                let budget = ctx
                    .deadline
                    .remaining_ms(now)
                    .map_or(StdDuration::from_secs(4 * 60), StdDuration::from_millis)
                    .saturating_sub(StdDuration::from_secs(60));
                let pass = crate::security_hunts::scheduler::run_due_hunts(&self.deps, now, budget)
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: pass.ran,
                    summary: format!(
                        "Ran {} scheduled hunts in {} projects: {} found events, {} could not run, {} were left for the next minute",
                        pass.ran, pass.projects, pass.found, pass.failed, pass.left
                    ),
                })
            }
            "SecurityHunts:SendNotification" => {
                let told = crate::security_hunts::notifications::SecurityHuntNotifications::new(
                    &self.deps,
                )
                .run_job(&ctx.payload)
                .await
                .map_err(HandlerError::Failed)?;
                let people = if told.len() == 1 { "person" } else { "people" };
                Ok(JobExecutionResult {
                    records_processed: u64::try_from(told.len()).unwrap_or(u64::MAX),
                    summary: format!("Told {} {people} what a scheduled hunt found", told.len()),
                })
            }
            "SecurityWatchlists:ReadListsFromUrls" => {
                // Lists are read while a minute of the job's time is left; a list left over is
                // still due next minute.
                let budget = ctx
                    .deadline
                    .remaining_ms(now)
                    .map_or(StdDuration::from_secs(4 * 60), StdDuration::from_millis)
                    .saturating_sub(StdDuration::from_secs(60));
                let pass =
                    crate::security_watchlists::url_read::WatchlistUrlReads::new(self.deps.clone())
                        .read_due_lists(now, budget)
                        .await
                        .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: pass.read,
                    summary: format!(
                        "Read {} watchlists from their addresses in {} projects: {} kept their values after a read that failed, {} were being read elsewhere, {} were left for the next minute",
                        pass.read, pass.projects, pass.failed, pass.busy, pass.left
                    ),
                })
            }
            "SecurityWatchlists:RemoveExpiredValues" => {
                let n = remove_expired_watchlist_values(&self.deps.pool, now)
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: n,
                    summary: format!("Removed {n} expired security watchlist item(s)"),
                })
            }
            "SecurityEntityRisk:Refresh" => {
                let (refreshed, forgotten) =
                    crate::security_entity_risk::recorder::EntityRisk::new(self.deps.clone())
                        .refresh_due()
                        .await;
                Ok(JobExecutionResult {
                    records_processed: refreshed,
                    summary: format!(
                        "Worked out {refreshed} entity risk scores again and forgot {forgotten} entities quiet for a month"
                    ),
                })
            }
            "SecurityEntityRisk:RecomputeProject" => {
                // A project whose Entity Criticality list changed: every entity weighed again.
                let Some(project_id) = payload_uuid(ctx, "projectId") else {
                    return Ok(JobExecutionResult {
                        records_processed: 0,
                        summary: "No project to recompute".to_string(),
                    });
                };
                let refreshed =
                    crate::security_entity_risk::recorder::EntityRisk::new(self.deps.clone())
                        .refresh_project(project_id, true)
                        .await;
                Ok(JobExecutionResult {
                    records_processed: refreshed,
                    summary: format!(
                        "Worked out the risk of {refreshed} entities of project {project_id} again"
                    ),
                })
            }
            other => Err(HandlerError::Failed(format!(
                "SecurityDetectionAndOpsExecutor does not handle `{other}`"
            ))),
        }
    }

    async fn execute_case_and_blocklist_job(
        &self,
        name: &str,
        ctx: &WorkerJobContext,
        now: DateTime<Utc>,
    ) -> Result<JobExecutionResult, HandlerError> {
        match name {
            "SecurityCases:ReviewAiHolds" => {
                let n = crate::security_case_ai_hold::review_holds(
                    &self.deps.pool,
                    &self.deps.service,
                    now,
                )
                .await
                .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: n,
                    summary: format!("Reviewed active AI holds and ended {n} hold(s)"),
                })
            }
            "SecurityCases:WorkCasesWithAi" => {
                let product = self
                    .deps
                    .branding
                    .product_name()
                    .await
                    .filter(|name| !name.trim().is_empty())
                    .unwrap_or_else(|| "OneUptime".to_owned());
                let ai_name = format!("{product} AI");
                let started = crate::security_case_ai_response::start_due_looks(
                    &self.deps.pool,
                    &self.deps.service,
                    &self.deps.env,
                    self.project_llm.as_deref(),
                    &ai_name,
                    now,
                )
                .await
                .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: started,
                    summary: format!("Started {started} OneUptime AI security case look(s)"),
                })
            }
            "SecurityCases:CheckResponseTargets" => {
                let checked = crate::security_case_targets::check_due_cases(
                    &self.deps.pool,
                    &self.deps.service,
                    now,
                )
                .await
                .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: checked.checked,
                    summary: format!(
                        "Checked the response targets of {} security case(s): {} about to be missed or missed",
                        checked.checked, checked.alerts
                    ),
                })
            }
            "SecurityCases:SendNotification" => {
                let run = crate::security_case_notifications::run_job(&self.deps, &ctx.payload)
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: u64::try_from(run.notified.len()).unwrap_or(u64::MAX),
                    summary: run.summary,
                })
            }
            "SecurityCases:SendAiWeeklyDigest" => {
                let sent = if let Some(pid) = payload_uuid(ctx, "projectId") {
                    crate::security_case_ai_weekly_digest::send_for_project(&self.deps, pid, now)
                        .await
                        .map_err(HandlerError::Failed)?
                } else {
                    crate::security_case_ai_weekly_digest::send_all(&self.deps, now)
                        .await
                        .map_err(HandlerError::Failed)?
                };
                Ok(JobExecutionResult {
                    records_processed: sent,
                    summary: format!("{name}: emailed {sent} weekly AI security case digest(s)"),
                })
            }
            "SecurityCases:CloseSourceAlerts" => {
                // A closed case's alerts, closed where they came from (`SecurityCaseSourceAlerts`).
                let summary = SecurityConnections::new(self.deps.clone())
                    .close_source_alerts(&ctx.payload, ctx.is_last_attempt())
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: 1,
                    summary,
                })
            }
            "SecurityBlocklist:CheckFeedsAreRead" => {
                let mail = self.deps.effective_mail_service();
                let checked = crate::security_blocklist_feed_health::check_feeds(
                    &self.deps.pool,
                    &self.deps.service,
                    &mail,
                    &ou_model_hooks::DashboardUrl::from_env(&self.deps.env),
                    now,
                )
                .await
                .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: checked.checked,
                    summary: format!(
                        "Checked {} blocklist feed(s): the owners of {} told their firewall stopped reading it",
                        checked.checked, checked.told
                    ),
                })
            }
            "SecurityBlocklist:PurgeFeedFetches" => {
                let n = purge_expired_feed_fetches(&self.deps.pool, now)
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: n,
                    summary: format!("Purged {n} expired blocklist feed fetch log(s)"),
                })
            }
            other => Err(HandlerError::Failed(format!(
                "SecurityDetectionAndOpsExecutor does not handle `{other}`"
            ))),
        }
    }
}

#[async_trait]
impl DomainJobExecutor for SecurityDetectionAndOpsExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let now = Utc::now();
        let policy = default_ssrf_policy(&self.deps);

        match spec.name {
            "DetectionRules:EvaluateDetectionRules"
            | "DetectionRules:EvaluateRealTime"
            | "SecurityEvents:PollSecurityEventConnections"
            | "SecurityEvents:RunSecurityEventConnection"
            | "SecurityEvents:ScanLogsForSecurityEvents"
            | "SecurityEvents:ScanTelemetryForSecurityEvents"
            | "SecurityEvents:ForwardSecurityEvents" => {
                self.execute_detection_and_event_job(spec.name, ctx, now, &policy)
                    .await
            }
            "ThreatIntel:PollThreatIntelFeeds"
            | "ThreatIntel:MatchThreatIntelIndicators"
            | "SecurityHunts:RunScheduledHunts"
            | "SecurityHunts:SendNotification"
            | "SecurityWatchlists:ReadListsFromUrls"
            | "SecurityWatchlists:RemoveExpiredValues"
            | "SecurityEntityRisk:Refresh"
            | "SecurityEntityRisk:RecomputeProject" => {
                self.execute_intel_hunt_watchlist_job(spec.name, ctx, now)
                    .await
            }
            "SecurityCases:ReviewAiHolds"
            | "SecurityCases:WorkCasesWithAi"
            | "SecurityCases:CheckResponseTargets"
            | "SecurityCases:SendNotification"
            | "SecurityCases:SendAiWeeklyDigest"
            | "SecurityCases:CloseSourceAlerts"
            | "SecurityBlocklist:CheckFeedsAreRead"
            | "SecurityBlocklist:PurgeFeedFetches" => {
                self.execute_case_and_blocklist_job(spec.name, ctx, now)
                    .await
            }
            other => Err(HandlerError::Failed(format!(
                "SecurityDetectionAndOpsExecutor does not handle `{other}`"
            ))),
        }
    }
}
