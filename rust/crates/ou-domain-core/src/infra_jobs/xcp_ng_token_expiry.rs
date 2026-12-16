//! Live `XcpNg:WarnExpiringApiTokens` executor overriding the daily 25-random-member spam
//! job in `ou-workers/src/executors/domain_jobs.rs` (`#14467` Finding 7).
//!
//! Parity with Node's `XcpNgApiTokenExpiry.ts`:
//! - Sends AT MOST TWO notices per token expiry date:
//!   1. `TwoWeeks` (occurrence 1) when `expiresAt <= now + 14 days` and not yet warned.
//!   2. `LastDay` (occurrence 2) when `expiresAt <= now + 1 day` and not yet warned inside
//!      the last day (`warnedAt < expiresAt - 1 day`).
//! - Uses an atomic CAS on `(apiTokenExpiresAt, apiTokenExpiryWarnedAt)` so concurrent
//!   workers never duplicate notices and a renewed token immediately stops old warnings.
//! - Targets pool owners (`XcpNgPoolOwnerUser` + accepted members of `XcpNgPoolOwnerTeam`),
//!   falling back to project owners (`resolve_project_owner_user_ids`) — NEVER 25 arbitrary
//!   project members!
//! - Respects per-user notification settings, writes `OwnerNotificationDelivery` audit rows,
//!   and posts `XcpNgPoolFeed` items.

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_notifications::email_service::{EmailSendOptions, OutgoingEmail};
use ou_notifications::email_templates::EmailEnvelope;
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::executors::owner_notifications::resolve_project_owner_user_ids;
use ou_workers::executors::support::failed;
use ou_workers::ExecutorDeps;
use sqlx::{PgPool, Row};
use std::collections::BTreeSet;
use std::sync::Arc;
use uuid::Uuid;

/// Catalog job name overridden by this module.
pub const XCP_NG_WARN_EXPIRING_TOKENS_JOB: &str = "XcpNg:WarnExpiringApiTokens";

const OWNER_DELIVERY_KIND: &str = "XcpNgApiTokenExpiring";
const NOTIFICATION_EVENT_TYPE: &str = "XCP-ng API Token Expiring";
const PAGE_SIZE: i64 = 200;

/// Which of the two allowed token expiry notices is due for a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenExpiryStage {
    /// First notice: <= 14 days before expiry (occurrence 1).
    TwoWeeks,
    /// Second and final notice: <= 1 day before expiry (occurrence 2).
    LastDay,
}

impl TokenExpiryStage {
    /// 1-indexed occurrence number stored in `OwnerNotificationDelivery.occurrence`.
    pub fn occurrence(self) -> i32 {
        match self {
            Self::TwoWeeks => 1,
            Self::LastDay => 2,
        }
    }

    /// Feed display color matching Node (`Yellow` for 14d, `Red` for last day).
    pub fn feed_color(self) -> &'static str {
        match self {
            Self::TwoWeeks => "#eab308",
            Self::LastDay => "#ef4444",
        }
    }
}

/// Decides whether a notice is due for `(expires_at, warned_at)` at `now`.
/// Guarantees at most TWO notices per expiry date (one within 14 days, one on the last day),
/// and zero notices once the last-day notice has been sent or the token is >14 days away.
pub fn due_token_expiry_stage(
    expires_at: DateTime<Utc>,
    warned_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Option<TokenExpiryStage> {
    let last_day_start = expires_at - ChronoDuration::days(1);
    let two_weeks_start = expires_at - ChronoDuration::days(14);

    if now >= last_day_start {
        // Last-day notice due only if never warned OR previous warning was before the last day.
        match warned_at {
            None => Some(TokenExpiryStage::LastDay),
            Some(w) if w < last_day_start => Some(TokenExpiryStage::LastDay),
            Some(_) => None,
        }
    } else if now >= two_weeks_start {
        // Two-week notice due only if never warned for this expiry date.
        if warned_at.is_none() {
            Some(TokenExpiryStage::TwoWeeks)
        } else {
            None
        }
    } else {
        None
    }
}

/// Persists `apiTokenExpiresAt` reported by a probe collection or connection test, and clears
/// `apiTokenExpiryWarnedAt` whenever the token was renewed (new expiry > stored expiry).
///
/// Wire into `ou-workers/src/consumers/probe_ingest_queues.rs` when ingesting
/// `ProbeIngestQueueKind::XcpNgCollection` / `XcpNgTest` reports containing `summary.apiToken.expiresAt`.
pub async fn record_xcp_ng_token_expiry_from_probe(
    pool: &PgPool,
    connection_id: Uuid,
    reported_expires_at: DateTime<Utc>,
) -> Result<bool, sqlx::Error> {
    let existing: Option<Option<DateTime<Utc>>> = sqlx::query_scalar(
        r#"SELECT "apiTokenExpiresAt"
           FROM "XcpNgConnection"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(connection_id)
    .fetch_optional(pool)
    .await?;

    let Some(stored_expires_at) = existing else {
        return Ok(false);
    };

    let renewed = match stored_expires_at {
        Some(prev) => reported_expires_at > prev,
        None => true,
    };

    if renewed {
        sqlx::query(
            r#"UPDATE "XcpNgConnection"
               SET "apiTokenExpiresAt" = $2,
                   "apiTokenExpiryWarnedAt" = NULL,
                   "updatedAt" = NOW()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(connection_id)
        .bind(reported_expires_at)
        .execute(pool)
        .await?;
    } else {
        sqlx::query(
            r#"UPDATE "XcpNgConnection"
               SET "apiTokenExpiresAt" = $2,
                   "updatedAt" = NOW()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(connection_id)
        .bind(reported_expires_at)
        .execute(pool)
        .await?;
    }
    Ok(true)
}

/// Resolved target recipients `(user_ids, is_project_owner_fallback, pool_ids_and_names)`.
pub type XcpNgExpiryTargets = (Vec<Uuid>, bool, Vec<(Uuid, String)>);

/// Resolves the exact target recipients for a connection's expiring API token:
/// 1. Owners of all probe-collected pools using `connection_id` (`XcpNgPoolOwnerUser` +
///    accepted members of `XcpNgPoolOwnerTeam`).
/// 2. If no pool owners exist, falls back to the project's owners (`resolve_project_owner_user_ids`).
///
/// Returns `(user_ids, is_project_owner_fallback, pool_ids_and_names)`.
pub async fn resolve_xcp_ng_token_expiry_targets(
    pool: &PgPool,
    project_id: Uuid,
    connection_id: Uuid,
) -> Result<XcpNgExpiryTargets, sqlx::Error> {
    let pools: Vec<(Uuid, String)> = sqlx::query_as(
        r#"SELECT "_id", "name"
           FROM "XcpNgPool"
           WHERE "projectId" = $1
             AND "xcpNgConnectionId" = $2
             AND "collectionMethod" = 'Probe'
             AND "deletedAt" IS NULL
           ORDER BY "name" ASC"#,
    )
    .bind(project_id)
    .bind(connection_id)
    .fetch_all(pool)
    .await?;

    let pool_ids: Vec<Uuid> = pools.iter().map(|(id, _)| *id).collect();
    let mut owners: BTreeSet<Uuid> = BTreeSet::new();

    if !pool_ids.is_empty() {
        let direct_users: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT DISTINCT "userId"
               FROM "XcpNgPoolOwnerUser"
               WHERE "projectId" = $1
                 AND "xcpNgPoolId" = ANY($2)
                 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(&pool_ids)
        .fetch_all(pool)
        .await?;
        owners.extend(direct_users);

        let team_users: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT DISTINCT tm."userId"
               FROM "XcpNgPoolOwnerTeam" pot
               INNER JOIN "TeamMember" tm ON tm."teamId" = pot."teamId"
               WHERE pot."projectId" = $1
                 AND pot."xcpNgPoolId" = ANY($2)
                 AND pot."deletedAt" IS NULL
                 AND tm."projectId" = $1
                 AND tm."hasAcceptedInvitation" = TRUE
                 AND tm."deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(&pool_ids)
        .fetch_all(pool)
        .await?;
        owners.extend(team_users);
    }

    if !owners.is_empty() {
        return Ok((owners.into_iter().collect(), false, pools));
    }

    let project_owners = resolve_project_owner_user_ids(pool, project_id)
        .await
        .unwrap_or_default();
    Ok((project_owners, true, pools))
}

async fn user_allows_email_notification(pool: &PgPool, project_id: Uuid, user_id: Uuid) -> bool {
    let row: Option<bool> = sqlx::query_scalar(
        r#"SELECT "alertByEmail"
           FROM "UserNotificationSetting"
           WHERE "projectId" = $1
             AND "userId" = $2
             AND "eventType" = $3
             AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(user_id)
    .bind(NOTIFICATION_EVENT_TYPE)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    row.unwrap_or(true)
}

/// Runs `XcpNg:WarnExpiringApiTokens` at `now`, returning the number of connections warned.
pub async fn run_warn_expiring_xcp_ng_tokens(
    deps: &ExecutorDeps,
    now: DateTime<Utc>,
) -> Result<u64, sqlx::Error> {
    let pool = &deps.pool;
    let soon = now + ChronoDuration::days(14);
    let mail_service = deps.effective_mail_service();

    let mut cursor = Uuid::nil();
    let mut warned = 0u64;

    loop {
        let rows = sqlx::query(
            r#"SELECT "_id", "projectId", "name", "apiTokenExpiresAt", "apiTokenExpiryWarnedAt"
               FROM "XcpNgConnection"
               WHERE "deletedAt" IS NULL
                 AND "isApiTokenSet" = TRUE
                 AND "apiTokenExpiresAt" IS NOT NULL
                 AND "apiTokenExpiresAt" <= $1
                 AND "_id" > $2
               ORDER BY "_id" ASC
               LIMIT $3"#,
        )
        .bind(soon)
        .bind(cursor)
        .bind(PAGE_SIZE)
        .fetch_all(pool)
        .await?;

        if rows.is_empty() {
            break;
        }
        let page_len = rows.len() as i64;

        for row in rows {
            let conn_id: Uuid = row.try_get("_id")?;
            cursor = conn_id;
            let project_id: Uuid = row.try_get("projectId")?;
            let name: String = row.try_get("name").unwrap_or_default();
            let expires_at: DateTime<Utc> = row.try_get("apiTokenExpiresAt")?;
            let warned_at: Option<DateTime<Utc>> =
                row.try_get("apiTokenExpiryWarnedAt").unwrap_or(None);

            let Some(stage) = due_token_expiry_stage(expires_at, warned_at, now) else {
                continue;
            };

            // Atomic CAS on (apiTokenExpiresAt, apiTokenExpiryWarnedAt).
            let cas = sqlx::query(
                r#"UPDATE "XcpNgConnection"
                   SET "apiTokenExpiryWarnedAt" = $2, "updatedAt" = $2
                   WHERE "_id" = $1
                     AND "deletedAt" IS NULL
                     AND "isApiTokenSet" = TRUE
                     AND "apiTokenExpiresAt" = $3
                     AND "apiTokenExpiryWarnedAt" IS NOT DISTINCT FROM $4"#,
            )
            .bind(conn_id)
            .bind(now)
            .bind(expires_at)
            .bind(warned_at)
            .execute(pool)
            .await?;

            if cas.rows_affected() == 0 {
                continue;
            }

            let (targets, is_project_owner_fallback, pools) =
                resolve_xcp_ng_token_expiry_targets(pool, project_id, conn_id).await?;

            let expiry_label = expires_at.format("%Y-%m-%d %H:%M UTC").to_string();
            let (subject, markdown) = match stage {
                TokenExpiryStage::TwoWeeks => (
                    format!("XCP-ng API token expires within 14 days: {name}"),
                    format!(
                        "The Xen Orchestra API token for XCP-ng connection **{name}** expires on **{expiry_label}**. Renew the token to keep monitoring uninterrupted."
                    ),
                ),
                TokenExpiryStage::LastDay => (
                    format!("Final warning: XCP-ng API token expires within 24 hours: {name}"),
                    format!(
                        "The Xen Orchestra API token for XCP-ng connection **{name}** expires on **{expiry_label}** (less than 24 hours remaining). Renew it now."
                    ),
                ),
            };

            // Record feed items on each pool read by this connection.
            for (pool_id, _) in &pools {
                let _ = sqlx::query(
                    r#"INSERT INTO "XcpNgPoolFeed"
                       ("_id", "version", "projectId", "xcpNgPoolId", "feedInfoInMarkdown",
                        "xcpNgPoolFeedEventType", "displayColor", "postedAt", "createdAt", "updatedAt")
                       VALUES ($1, 1, $2, $3, $4, 'ApiTokenExpiring', $5, $6, $6, $6)"#,
                )
                .bind(Uuid::new_v4())
                .bind(project_id)
                .bind(pool_id)
                .bind(&markdown)
                .bind(stage.feed_color())
                .bind(now)
                .execute(pool)
                .await;
            }

            for user_id in targets {
                let email_allowed = user_allows_email_notification(pool, project_id, user_id).await;
                let mut delivery_status = "Skipped";

                if email_allowed {
                    let user_email: Option<String> = sqlx::query_scalar(
                        r#"SELECT "email" FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                    )
                    .bind(user_id)
                    .fetch_optional(pool)
                    .await
                    .ok()
                    .flatten();

                    if let Some(addr) = user_email
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        let msg = OutgoingEmail {
                            to_email: addr.to_string(),
                            envelope: EmailEnvelope {
                                subject: subject.clone(),
                                is_subject_literal: true,
                                body: Some(format!("<p>{}</p>", markdown)),
                                ..Default::default()
                            },
                            ..Default::default()
                        };
                        let opts = EmailSendOptions {
                            project_id: Some(project_id.to_string()),
                            ..Default::default()
                        };
                        match mail_service.send(&msg, &opts).await {
                            Ok(_) => delivery_status = "Sent",
                            Err(_) => delivery_status = "Failed",
                        }
                    }
                }

                let _ = sqlx::query(
                    r#"INSERT INTO "OwnerNotificationDelivery"
                       ("_id", "version", "projectId", "kind", "resourceId", "eventId",
                        "occurrence", "userId", "isProjectOwner", "status", "attempts",
                        "attemptedAt", "createdAt", "updatedAt")
                       VALUES ($1, 1, $2, $3, $4, $4, $5, $6, $7, $8, 1, $9, $9, $9)"#,
                )
                .bind(Uuid::new_v4())
                .bind(project_id)
                .bind(OWNER_DELIVERY_KIND)
                .bind(conn_id)
                .bind(stage.occurrence())
                .bind(user_id)
                .bind(is_project_owner_fallback)
                .bind(delivery_status)
                .bind(now)
                .execute(pool)
                .await;
            }

            warned += 1;
        }

        if page_len < PAGE_SIZE {
            break;
        }
    }

    Ok(warned)
}

#[derive(Debug)]
struct XcpNgTokenExpiryExecutor {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for XcpNgTokenExpiryExecutor {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        _ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let warned = run_warn_expiring_xcp_ng_tokens(&self.deps, Utc::now())
            .await
            .map_err(failed)?;
        Ok(JobExecutionResult {
            records_processed: warned,
            summary: format!("Sent XCP-ng API token expiry warning for {warned} connection(s)."),
        })
    }
}

/// Registers the `XcpNg:WarnExpiringApiTokens` executor override onto `registry`.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    registry.register_job(
        XCP_NG_WARN_EXPIRING_TOKENS_JOB,
        Arc::new(XcpNgTokenExpiryExecutor { deps: deps.clone() }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expiry_stage_sends_at_most_two_notices_per_expiry_date() {
        let now = Utc::now();
        // 20 days out: no warning yet.
        assert_eq!(
            due_token_expiry_stage(now + ChronoDuration::days(20), None, now),
            None
        );
        // 10 days out, never warned: TwoWeeks.
        let exp10 = now + ChronoDuration::days(10);
        assert_eq!(
            due_token_expiry_stage(exp10, None, now),
            Some(TokenExpiryStage::TwoWeeks)
        );
        // 10 days out, already warned 2 days ago: NONE (no daily spam!).
        assert_eq!(
            due_token_expiry_stage(exp10, Some(now - ChronoDuration::days(2)), now),
            None
        );
        // 12 hours out, warned 10 days ago (before last day): LastDay!
        let exp12h = now + ChronoDuration::hours(12);
        assert_eq!(
            due_token_expiry_stage(exp12h, Some(now - ChronoDuration::days(10)), now),
            Some(TokenExpiryStage::LastDay)
        );
        // 12 hours out, already warned 2 hours ago (inside last day): NONE!
        assert_eq!(
            due_token_expiry_stage(exp12h, Some(now - ChronoDuration::hours(2)), now),
            None
        );
    }
}
