//! Sends the email that stands for the many notifications one person got at once
//! (`EmailRollup:FlushDueRollups`).

use super::rollup_email::{rollup_email, RollupItem, RollupLinks};
use super::*;
use crate::cron::HandlerError;
use crate::execution::JobDeadline;
use crate::executors::support::{failed, ExecutorDeps};
use crate::user_notifications::{ChannelDispatcher, NotificationAbout};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use sqlx::{PgPool, Row};
use std::collections::HashSet;
use uuid::Uuid;

/// Job #19: `EmailRollup:FlushDueRollups` (owner-email burst rollup using
/// `NotificationRollup.hbs`).
pub async fn flush_due_email_rollups(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let cutoff = now - ChronoDuration::minutes(EMAIL_ROLLUP_FLUSH_AFTER_MINUTES);
    let epoch_secs =
        (now.timestamp() / (EMAIL_ROLLUP_EPOCH_MINUTES * 60)) * (EMAIL_ROLLUP_EPOCH_MINUTES * 60);
    let claim_epoch = DateTime::from_timestamp(epoch_secs, 0).unwrap_or(now);
    let dispatcher = ChannelDispatcher::from_executor_deps(deps);
    let mut processed = 0u64;

    let buckets: Vec<(Uuid, Uuid, String)> = sqlx::query_as(
        r#"SELECT DISTINCT "projectId", "userId", "toEmail"
           FROM "UserNotificationEmailRollupItem"
           WHERE "deletedAt" IS NULL
             AND "sentAt" IS NULL
             AND "createdAt" <= $1
           LIMIT $2"#,
    )
    .bind(cutoff)
    .bind(i64::try_from(EMAIL_ROLLUP_MAX_BUCKETS_PER_TICK).unwrap_or(50))
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    for (project_id, user_id, to_email) in buckets {
        if deadline.has_passed() {
            break;
        }
        let batch_id = Uuid::new_v4();
        let inserted = sqlx::query(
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
        .bind(&to_email)
        .bind(claim_epoch)
        .execute(&deps.pool)
        .await;
        let Ok(ins) = inserted else {
            continue;
        };
        if ins.rows_affected() == 0 {
            continue;
        }

        let bucket = (project_id, user_id, to_email.as_str());
        let stamped = match claim_items(&deps.pool, batch_id, bucket, now).await {
            Ok(items) => items,
            Err(error) => {
                // They go on waiting, and the next batch takes them.
                let reason = format!("The notifications could not be read: {error}");
                let _ = finalize_rollup_batch(&deps.pool, batch_id, "Failed", 0, &reason).await;
                continue;
            }
        };

        if stamped.is_empty() {
            let _ =
                finalize_rollup_batch(&deps.pool, batch_id, "Empty", 0, "No pending items.").await;
            continue;
        }

        // Re-verify membership, verified email, and enabled event types.
        let is_member: bool = sqlx::query_scalar(
            r#"SELECT EXISTS(
                   SELECT 1 FROM "TeamMember"
                   WHERE "projectId" = $1 AND "userId" = $2
                     AND "hasAcceptedInvitation" = TRUE AND "deletedAt" IS NULL
               )"#,
        )
        .bind(project_id)
        .bind(user_id)
        .fetch_one(&deps.pool)
        .await
        .unwrap_or(false);

        let email_verified: bool = sqlx::query_scalar(
            r#"SELECT EXISTS(
                   SELECT 1 FROM "UserEmail"
                   WHERE "projectId" = $1 AND "userId" = $2
                     AND LOWER("email") = LOWER($3)
                     AND "isVerified" = TRUE AND "deletedAt" IS NULL
               )"#,
        )
        .bind(project_id)
        .bind(user_id)
        .bind(&to_email)
        .fetch_one(&deps.pool)
        .await
        .unwrap_or(false);

        if !is_member || !email_verified {
            let _ = finalize_rollup_batch(
                &deps.pool,
                batch_id,
                "Skipped",
                i32::try_from(stamped.len()).unwrap_or(0),
                "User is no longer a project member or email is unverified.",
            )
            .await;
            processed = processed.saturating_add(1);
            continue;
        }

        let enabled_events: HashSet<String> = sqlx::query_scalar::<_, String>(
            r#"SELECT "eventType" FROM "UserNotificationSetting"
               WHERE "projectId" = $1 AND "userId" = $2
                 AND "alertByEmail" = TRUE AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(user_id)
        .fetch_all(&deps.pool)
        .await
        .unwrap_or_default()
        .into_iter()
        .collect();

        let mut items = stamped;
        items.retain(|item| enabled_events.is_empty() || enabled_events.contains(&item.event_type));

        if items.is_empty() {
            let _ = finalize_rollup_batch(
                &deps.pool,
                batch_id,
                "Skipped",
                0,
                "All rolled-up notification types were disabled by user.",
            )
            .await;
            processed = processed.saturating_add(1);
            continue;
        }

        let project_name: String = sqlx::query_scalar(
            r#"SELECT "name" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_optional(&deps.pool)
        .await
        .ok()
        .flatten()
        .unwrap_or_default();

        let count = items.len();
        let dashboard = format!("{}/dashboard/{project_id}", deps.public_base_url());
        let links = RollupLinks {
            project: format!("{dashboard}/home"),
            preferences: format!("{dashboard}/user-settings/email-preferences"),
        };
        let envelope = rollup_email(&project_name, &links, &items);
        let about = NotificationAbout {
            project_id: Some(project_id),
            user_id: Some(user_id),
            ..NotificationAbout::default()
        };
        let out = dispatcher
            .send_email(&to_email, envelope, &about, None)
            .await;
        let (st, msg) = if out.sent {
            ("Sent", "Rollup digest email sent.")
        } else {
            ("Failed", out.status_message.as_str())
        };
        let _ = finalize_rollup_batch(
            &deps.pool,
            batch_id,
            st,
            i32::try_from(count).unwrap_or(0),
            msg,
        )
        .await;
        processed = processed.saturating_add(1);
    }

    Ok(processed)
}

/// Takes the oldest notifications that wait for an email to this address into the batch, the
/// oldest first.
async fn claim_items(
    pool: &PgPool,
    batch_id: Uuid,
    (project_id, user_id, to_email): (Uuid, Uuid, &str),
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
