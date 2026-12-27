//! Sends the email that stands for the many notifications one person got at once
//! (`EmailRollup:FlushDueRollups`).
//!
//! A notification counts as sent once its email was taken. Until then it waits: the next email to
//! that person has what the last one could not bring, also after the server was stopped in the
//! middle of one.

use super::rollup_email::{rollup_email, RollupItem, RollupLinks};
use super::*;
use crate::cron::HandlerError;
use crate::execution::{CronRunReport, JobDeadline};
use crate::executors::support::{failed, ExecutorDeps};
use crate::user_notifications::{ChannelDispatcher, NotificationAbout};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use sqlx::{PgPool, Row};
use std::collections::HashSet;
use std::time::Duration as StdDuration;
use uuid::Uuid;

/// How long a batch may say that its email is on its way: longer than a run lasts. After that the
/// server was stopped in the middle, and the next batch takes its notifications. Whether they went
/// out nobody knows then, and an email that comes twice is better than one that never comes.
const UNDER_WAY_FOR_MINUTES: i64 = 10;
/// How old a notification gets while its email fails for a reason that passes.
const TRIED_FOR_HOURS: i64 = 24;
/// The same while its email is refused, which ends when somebody corrects the settings.
const TRIED_FOR_HOURS_WHEN_REFUSED: i64 = 1;
/// For how long after an email failed its project's people are served after everybody else.
const SERVED_LAST_FOR_MINUTES: i64 = 10;
/// How long it takes before each further try to write down that an email went out. Without that
/// note it would go out again.
const NOTED_AGAIN_AFTER: [StdDuration; 5] = [
    StdDuration::from_secs(1),
    StdDuration::from_secs(2),
    StdDuration::from_secs(5),
    StdDuration::from_secs(10),
    StdDuration::from_secs(20),
];

/// The project, the person and the address that notifications are held back for.
type Recipient = (Uuid, Uuid, String);

/// What came of the notifications that were held back for somebody.
enum Flushed {
    /// There were none, or another run has them.
    Nothing,
    /// They went out as one email, or are not wanted any more.
    Done,
    /// The email was not taken, for this reason.
    NotSent(String),
}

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
/// not serve everybody in an outage. An email that fails makes the run say so, and holds up
/// nobody else's.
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
            Ok(Flushed::NotSent(reason)) => report.partial("recipients", 1, 0, Some(reason)),
            Ok(flushed) => {
                let is_done = matches!(flushed, Flushed::Done);
                processed = processed.saturating_add(u64::from(is_done));
                report.partial("recipients", 0, 1, None);
            }
            Err(error) => report.partial("recipients", 1, 0, Some(error.to_string())),
        }
    }
    Ok(processed)
}

/// Whose notifications are due, those of the oldest first. Somebody who has had their email of
/// this epoch takes no place: more is left when they had too many for one email. The people of a
/// project whose emails failed lately come after everybody else's, and those whose own email
/// failed last: a mail server that is away takes the time of a whole run.
async fn longest_waiting(
    pool: &PgPool,
    now: DateTime<Utc>,
    claim_epoch: DateTime<Utc>,
) -> Result<Vec<Recipient>, sqlx::Error> {
    sqlx::query_as(
        r#"WITH due AS (
               SELECT i."projectId", i."userId", i."toEmail", MIN(i."createdAt") AS "since"
               FROM "UserNotificationEmailRollupItem" i
               WHERE i."deletedAt" IS NULL
                 AND i."sentAt" IS NULL
                 AND i."createdAt" <= $1
                 AND NOT EXISTS (
                     SELECT 1 FROM "UserNotificationEmailRollupBatch" b
                     WHERE b."_id" = i."rollupBatchId"
                       AND b."status" = 'Claimed' AND b."claimedAt" > $4
                 )
               GROUP BY i."projectId", i."userId", i."toEmail"
           ),
           failing AS (
               SELECT p."projectId"
               FROM (SELECT DISTINCT "projectId" FROM due) p
               WHERE EXISTS (
                   SELECT 1 FROM "UserNotificationEmailRollupBatch" b
                   WHERE b."projectId" = p."projectId" AND b."claimEpochStartsAt" >= $5
                     AND b."status" = 'Failed'
               )
           )
           SELECT d."projectId", d."userId", d."toEmail"
           FROM due d
           WHERE NOT EXISTS (
               SELECT 1 FROM "UserNotificationEmailRollupBatch" b
               WHERE b."projectId" = d."projectId" AND b."userId" = d."userId"
                 AND b."toEmail" = d."toEmail" AND b."claimEpochStartsAt" = $2
           )
           ORDER BY EXISTS (
                        SELECT 1 FROM "UserNotificationEmailRollupBatch" b
                        WHERE b."projectId" = d."projectId" AND b."userId" = d."userId"
                          AND b."toEmail" = d."toEmail" AND b."claimEpochStartsAt" >= $5
                          AND b."status" = 'Failed'
                    ),
                    d."projectId" IN (SELECT "projectId" FROM failing),
                    d."since"
           LIMIT $3"#,
    )
    .bind(now - ChronoDuration::minutes(EMAIL_ROLLUP_FLUSH_AFTER_MINUTES))
    .bind(claim_epoch)
    .bind(EMAIL_ROLLUP_MAX_BUCKETS_PER_TICK)
    .bind(now - ChronoDuration::minutes(UNDER_WAY_FOR_MINUTES))
    .bind(claim_epoch - ChronoDuration::minutes(SERVED_LAST_FOR_MINUTES))
    .fetch_all(pool)
    .await
}

/// Sends what is held back for `recipient` as one email. What it depends on is read before
/// anything is taken: when the database fails, the notifications wait for a later run.
async fn send_held_back(
    deps: &ExecutorDeps,
    dispatcher: &ChannelDispatcher,
    recipient: &Recipient,
    now: DateTime<Utc>,
    claim_epoch: DateTime<Utc>,
) -> Result<Flushed, sqlx::Error> {
    let pool = &deps.pool;
    let (project_id, user_id, to_email) = recipient;
    let standing = Standing::read(pool, recipient).await?;
    let batch_id = Uuid::new_v4();
    let claimed = sqlx::query(
        r#"INSERT INTO "UserNotificationEmailRollupBatch" (
               "_id", "createdAt", "updatedAt", "version",
               "projectId", "userId", "toEmail",
               "claimEpochStartsAt", "claimedAt", "itemCount",
               "status", "statusMessage", "createdByActorType"
           ) VALUES ($1, $2, $2, 1, $3, $4, $5, $6, $2, 0, 'Claimed', 'Claimed for flush.',
               'System')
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
        return Ok(Flushed::Nothing);
    }

    let mut items = match claim_items(pool, batch_id, recipient, now).await {
        Ok(items) => items,
        Err(error) => {
            // They go on waiting, and the next batch takes them.
            let reason = format!("The notifications could not be read: {error}");
            let all_of_them = Some(DateTime::UNIX_EPOCH);
            BatchEnd::new("Failed", 0, &reason, all_of_them)
                .note(pool, batch_id)
                .await?;
            return Err(error);
        }
    };
    if items.is_empty() {
        BatchEnd::new("Empty", 0, "No pending items.", None)
            .note(pool, batch_id)
            .await?;
        return Ok(Flushed::Nothing);
    }

    let taken = items.len();
    items.retain(|item| standing.wants_by_email.contains(&item.event_type));
    let (end, flushed) = match standing.reason_to_send_nothing(&items) {
        Some(reason) => (BatchEnd::new("Skipped", taken, reason, None), Flushed::Done),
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
                let sent = "Rollup digest email sent.";
                (
                    BatchEnd::new("Sent", items.len(), sent, None),
                    Flushed::Done,
                )
            } else {
                let tried_for = if out.another_try.is_due() {
                    TRIED_FOR_HOURS
                } else {
                    TRIED_FOR_HOURS_WHEN_REFUSED
                };
                let wait_on_since = Some(now - ChronoDuration::hours(tried_for));
                let reason = out.status_message;
                (
                    BatchEnd::new("Failed", items.len(), &reason, wait_on_since),
                    Flushed::NotSent(reason),
                )
            }
        }
    };
    end.note_surely(pool, batch_id).await?;
    Ok(flushed)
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
/// oldest first. What another batch is sending is left to that one, and of two that take the same
/// at one moment only the first gets it.
async fn claim_items(
    pool: &PgPool,
    batch_id: Uuid,
    (project_id, user_id, to_email): &Recipient,
    now: DateTime<Utc>,
) -> Result<Vec<RollupItem>, sqlx::Error> {
    let rows = sqlx::query(
        r#"WITH picked AS (
               SELECT w."_id", w."rollupBatchId" FROM "UserNotificationEmailRollupItem" w
               WHERE w."deletedAt" IS NULL
                 AND w."sentAt" IS NULL
                 AND w."projectId" = $1
                 AND w."userId" = $2
                 AND w."toEmail" = $3
                 AND NOT EXISTS (
                     SELECT 1 FROM "UserNotificationEmailRollupBatch" b
                     WHERE b."_id" = w."rollupBatchId"
                       AND b."status" = 'Claimed' AND b."claimedAt" > $7
                 )
               ORDER BY w."createdAt" ASC, w."_id" ASC
               LIMIT $4
           )
           UPDATE "UserNotificationEmailRollupItem" i
           SET "rollupBatchId" = $6, "updatedAt" = $5
           FROM picked
           WHERE i."_id" = picked."_id" AND i."sentAt" IS NULL
             AND i."rollupBatchId" IS NOT DISTINCT FROM picked."rollupBatchId"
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
    .bind(now - ChronoDuration::minutes(UNDER_WAY_FOR_MINUTES))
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

/// How a batch ended, as its row says it.
struct BatchEnd {
    status: &'static str,
    item_count: i32,
    message: String,
    /// The notifications from this time on wait for the next batch; none does without it.
    wait_on_since: Option<DateTime<Utc>>,
}

impl BatchEnd {
    fn new(
        status: &'static str,
        item_count: usize,
        message: &str,
        wait_on_since: Option<DateTime<Utc>>,
    ) -> Self {
        Self {
            status,
            item_count: i32::try_from(item_count).unwrap_or(0),
            message: message.chars().take(500).collect(),
            wait_on_since,
        }
    }

    /// Writes it down, together with which of the batch's notifications are done with.
    async fn note(&self, pool: &PgPool, batch_id: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"WITH ended AS (
                   UPDATE "UserNotificationEmailRollupBatch"
                   SET "status" = $2::text,
                       "itemCount" = $3,
                       "statusMessage" = $4,
                       "sentAt" = CASE WHEN $2 = 'Sent' THEN NOW() ELSE "sentAt" END,
                       "updatedAt" = NOW()
                   WHERE "_id" = $1 AND "deletedAt" IS NULL
               )
               UPDATE "UserNotificationEmailRollupItem"
               SET "sentAt" = NOW(), "updatedAt" = NOW()
               WHERE "rollupBatchId" = $1 AND "sentAt" IS NULL
                 AND ($5::timestamptz IS NULL OR "createdAt" < $5)"#,
        )
        .bind(batch_id)
        .bind(self.status)
        .bind(self.item_count)
        .bind(&self.message)
        .bind(self.wait_on_since)
        .execute(pool)
        .await?;
        Ok(())
    }

    /// [`Self::note`], tried again while the database does not take it.
    async fn note_surely(&self, pool: &PgPool, batch_id: Uuid) -> Result<(), sqlx::Error> {
        for pause in NOTED_AGAIN_AFTER {
            let Err(error) = self.note(pool, batch_id).await else {
                return Ok(());
            };
            tracing::warn!(%batch_id, %error, "How a collected email ended could not be written, and is tried again.");
            tokio::time::sleep(pause).await;
        }
        self.note(pool, batch_id).await
    }
}
