//! Sends the email that stands for the many notifications one person got at once
//! (`EmailRollup:FlushDueRollups`).

use super::rollup_email::{rollup_email, RollupItem, RollupLinks};
use super::*;
use crate::cron::HandlerError;
use crate::execution::{CronRunReport, JobDeadline};
use crate::executors::support::{failed, ExecutorDeps};
use crate::user_notifications::{ChannelDispatcher, NotificationAbout};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use sqlx::{PgPool, Row};
use std::collections::HashSet;
use uuid::Uuid;

/// The project, the person and the address that notifications are held back for.
type Recipient = (Uuid, Uuid, String);

/// Job #19: `EmailRollup:FlushDueRollups` (owner-email burst rollup using
/// `NotificationRollup.hbs`).
pub async fn flush_due_email_rollups(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    report: &CronRunReport,
) -> Result<u64, HandlerError> {
    flush_rollups_due_at(deps, deadline, report, Utc::now()).await
}

/// Sends those that are due at `now`, to the people who have waited longest first: one run does
/// not serve everybody in an outage.
pub(super) async fn flush_rollups_due_at(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    report: &CronRunReport,
    now: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let epoch_secs =
        (now.timestamp() / (EMAIL_ROLLUP_EPOCH_MINUTES * 60)) * (EMAIL_ROLLUP_EPOCH_MINUTES * 60);
    let claim_epoch = DateTime::from_timestamp(epoch_secs, 0).unwrap_or(now);
    let dispatcher = ChannelDispatcher::from_executor_deps(deps);
    let mut processed = 0u64;
    let recipients = longest_waiting(&deps.pool, now, claim_epoch).await;
    for recipient in recipients.map_err(failed)? {
        if deadline.has_passed() {
            break;
        }
        match send_held_back(deps, &dispatcher, &recipient, now, claim_epoch).await {
            Ok(had_any) => {
                processed = processed.saturating_add(u64::from(had_any));
                report.partial("recipients", 0, 1, None);
            }
            Err(error) => report.partial("recipients", 1, 0, Some(error.to_string())),
        }
    }
    Ok(processed)
}

/// Whose notifications are due, those of the oldest first. Somebody who has had their email of
/// this epoch takes no place: more is left when they had too many for one email.
async fn longest_waiting(
    pool: &PgPool,
    now: DateTime<Utc>,
    claim_epoch: DateTime<Utc>,
) -> Result<Vec<Recipient>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT i."projectId", i."userId", i."toEmail"
           FROM "UserNotificationEmailRollupItem" i
           WHERE i."deletedAt" IS NULL
             AND i."sentAt" IS NULL
             AND i."createdAt" <= $1
             AND NOT EXISTS (
                 SELECT 1 FROM "UserNotificationEmailRollupBatch" b
                 WHERE b."projectId" = i."projectId" AND b."userId" = i."userId"
                   AND b."toEmail" = i."toEmail" AND b."claimEpochStartsAt" = $2
             )
           GROUP BY i."projectId", i."userId", i."toEmail"
           ORDER BY MIN(i."createdAt")
           LIMIT $3"#,
    )
    .bind(now - ChronoDuration::minutes(EMAIL_ROLLUP_FLUSH_AFTER_MINUTES))
    .bind(claim_epoch)
    .bind(EMAIL_ROLLUP_MAX_BUCKETS_PER_TICK)
    .fetch_all(pool)
    .await
}

/// Sends what is held back for `recipient` as one email, and says whether there was anything.
/// What it depends on is read before anything is taken: when the database fails, the
/// notifications wait for a later run.
async fn send_held_back(
    deps: &ExecutorDeps,
    dispatcher: &ChannelDispatcher,
    recipient: &Recipient,
    now: DateTime<Utc>,
    claim_epoch: DateTime<Utc>,
) -> Result<bool, sqlx::Error> {
    let pool = &deps.pool;
    let (project_id, user_id, to_email) = recipient;
    let standing = Standing::read(pool, recipient).await?;
    let batch_id = Uuid::new_v4();
    let claimed = sqlx::query(
        r#"INSERT INTO "UserNotificationEmailRollupBatch" (
               "_id", "createdAt", "updatedAt", "version",
               "projectId", "userId", "toEmail",
               "claimEpochStartsAt", "claimedAt", "itemCount",
               "status", "statusMessage"
           ) VALUES ($1, $2, $2, 1, $3, $4, $5, $6, $2, 0, 'Claimed', 'Claimed for flush.')
           ON CONFLICT DO NOTHING"#,
    )
    .bind(batch_id)
    .bind(now)
    .bind(project_id)
    .bind(user_id)
    .bind(to_email)
    .bind(claim_epoch)
    .execute(pool)
    .await?;
    if claimed.rows_affected() == 0 {
        return Ok(false);
    }

    let mut items = match claim_items(pool, batch_id, recipient, now).await {
        Ok(items) => items,
        Err(error) => {
            // They go on waiting, and the next batch takes them.
            let reason = format!("The notifications could not be read: {error}");
            finalize_rollup_batch(pool, batch_id, "Failed", 0, &reason).await?;
            return Err(error);
        }
    };
    if items.is_empty() {
        finalize_rollup_batch(pool, batch_id, "Empty", 0, "No pending items.").await?;
        return Ok(false);
    }

    let taken = items.len();
    items.retain(|item| standing.wants_by_email.contains(&item.event_type));
    let (status, count, message) = match standing.reason_to_send_nothing(&items) {
        Some(reason) => ("Skipped", taken, reason.to_owned()),
        None => {
            let dashboard = format!("{}/dashboard/{project_id}", deps.public_base_url());
            let links = RollupLinks {
                project: format!("{dashboard}/home"),
                preferences: format!("{dashboard}/user-settings/email-preferences"),
            };
            let project_name = standing.project_name.unwrap_or_default();
            let envelope = rollup_email(&project_name, &links, &items);
            let about = NotificationAbout {
                project_id: Some(*project_id),
                user_id: Some(*user_id),
                ..NotificationAbout::default()
            };
            let out = dispatcher
                .send_email(to_email, envelope, &about, None)
                .await;
            if out.sent {
                let sent = "Rollup digest email sent.".to_owned();
                ("Sent", items.len(), sent)
            } else {
                ("Failed", items.len(), out.status_message)
            }
        }
    };
    let count = i32::try_from(count).unwrap_or(0);
    finalize_rollup_batch(pool, batch_id, status, count, &message).await?;
    Ok(true)
}

/// What decides whether somebody gets the notifications that were held back for them.
struct Standing {
    is_member: bool,
    is_address_verified: bool,
    /// The kinds of notifications whose emails are on.
    wants_by_email: HashSet<String>,
    /// `None` once the project is gone.
    project_name: Option<String>,
}

impl Standing {
    async fn read(
        pool: &PgPool,
        (project_id, user_id, to_email): &Recipient,
    ) -> Result<Self, sqlx::Error> {
        let row = sqlx::query(
            r#"SELECT EXISTS (
                          SELECT 1 FROM "TeamMember"
                          WHERE "projectId" = $1 AND "userId" = $2
                            AND "hasAcceptedInvitation" = TRUE AND "deletedAt" IS NULL
                      ) AS "isMember",
                      EXISTS (
                          SELECT 1 FROM "UserEmail"
                          WHERE "projectId" = $1 AND "userId" = $2
                            AND LOWER("email") = LOWER($3)
                            AND "isVerified" = TRUE AND "deletedAt" IS NULL
                      ) AS "isAddressVerified",
                      ARRAY(
                          SELECT "eventType" FROM "UserNotificationSetting"
                          WHERE "projectId" = $1 AND "userId" = $2
                            AND "alertByEmail" = TRUE AND "deletedAt" IS NULL
                      ) AS "wantsByEmail",
                      (
                          SELECT "name" FROM "Project"
                          WHERE "_id" = $1 AND "deletedAt" IS NULL
                      ) AS "projectName""#,
        )
        .bind(project_id)
        .bind(user_id)
        .bind(to_email)
        .fetch_one(pool)
        .await?;
        let wants_by_email: Vec<String> = row.try_get("wantsByEmail")?;
        Ok(Self {
            is_member: row.try_get("isMember")?,
            is_address_verified: row.try_get("isAddressVerified")?,
            wants_by_email: wants_by_email.into_iter().collect(),
            project_name: row.try_get("projectName")?,
        })
    }

    /// Why none of `wanted`, the notifications whose emails are still on, is sent.
    fn reason_to_send_nothing(&self, wanted: &[RollupItem]) -> Option<&'static str> {
        if self.project_name.is_none() {
            Some("The project was deleted.")
        } else if !self.is_member {
            Some("The user is no longer a member of the project.")
        } else if !self.is_address_verified {
            Some("The address is no longer a verified email address of the user.")
        } else if wanted.is_empty() {
            Some("The user has turned the emails of these notifications off.")
        } else {
            None
        }
    }
}

/// Takes the oldest notifications that wait for an email to this address into the batch, the
/// oldest first.
async fn claim_items(
    pool: &PgPool,
    batch_id: Uuid,
    (project_id, user_id, to_email): &Recipient,
    now: DateTime<Utc>,
) -> Result<Vec<RollupItem>, sqlx::Error> {
    let rows = sqlx::query(
        r#"WITH picked AS (
               SELECT "_id" FROM "UserNotificationEmailRollupItem"
               WHERE "deletedAt" IS NULL
                 AND "sentAt" IS NULL
                 AND "projectId" = $1
                 AND "userId" = $2
                 AND "toEmail" = $3
               ORDER BY "createdAt" ASC, "_id" ASC
               LIMIT $4
           )
           UPDATE "UserNotificationEmailRollupItem" i
           SET "sentAt" = $5, "rollupBatchId" = $6, "updatedAt" = $5
           FROM picked
           WHERE i."_id" = picked."_id" AND i."sentAt" IS NULL
           RETURNING i."eventType", i."rollupCategory", i."subject", i."viewLink",
                     i."severity", i."severityColor",
                     i."currentState", i."currentStateColor", i."createdAt""#,
    )
    .bind(project_id)
    .bind(user_id)
    .bind(to_email)
    .bind(EMAIL_ROLLUP_MAX_ITEMS_PER_BATCH)
    .bind(now)
    .bind(batch_id)
    .fetch_all(pool)
    .await?;
    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        items.push(RollupItem {
            event_type: row.try_get("eventType")?,
            category: row.try_get("rollupCategory")?,
            subject: row.try_get("subject")?,
            link: row.try_get("viewLink")?,
            severity: row.try_get("severity")?,
            severity_color: row.try_get("severityColor")?,
            state: row.try_get("currentState")?,
            state_color: row.try_get("currentStateColor")?,
            created_at: row.try_get("createdAt")?,
        });
    }
    items.sort_by_key(|item| item.created_at);
    Ok(items)
}

async fn finalize_rollup_batch(
    pool: &PgPool,
    batch_id: Uuid,
    status: &str,
    item_count: i32,
    message: &str,
) -> Result<(), sqlx::Error> {
    let clipped: String = message.chars().take(500).collect();
    sqlx::query(
        r#"UPDATE "UserNotificationEmailRollupBatch"
           SET "status" = $2,
               "itemCount" = $3,
               "statusMessage" = $4,
               "sentAt" = CASE WHEN $2 = 'Sent' THEN NOW() ELSE "sentAt" END,
               "updatedAt" = NOW()
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(batch_id)
    .bind(status)
    .bind(item_count)
    .bind(&clipped)
    .execute(pool)
    .await?;
    Ok(())
}
