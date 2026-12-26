//! A change of who is on call that could not be told, because the database failed for a moment. Its
//! schedules are left due for a hand-off: the job that hands schedules over
//! (`OnCallDutySchedule:RefreshHandoffTime`, every minute) works out who is on call in them and
//! tells the people of the change, and comes back every minute until that is done.

use chrono::{DateTime, Utc};
use ou_runtime::requests;
use sqlx::{AssertSqlSafe, PgPool};
use std::time::Duration;
use uuid::Uuid;

/// Finds these schedules themselves.
pub const BY_ID: &str = "SELECT unnest($1::uuid[])";

/// Finds the schedules in which these people take turns.
pub const OF_PEOPLE: &str = r#"SELECT "onCallDutyPolicyScheduleId"
    FROM "OnCallDutyPolicyScheduleLayerUser" WHERE "userId" = ANY($1) AND "deletedAt" IS NULL"#;

/// Finds the schedules with a layer that is off on these holiday calendars.
pub const OFF_ON_CALENDARS: &str = r#"SELECT "onCallDutyPolicyScheduleId"
    FROM "OnCallDutyPolicyScheduleLayer"
    WHERE "holidayCalendarId" = ANY($1) AND "deletedAt" IS NULL"#;

/// How long the first try in the background waits, and the longest that a later one does.
const WAITS: [Duration; 2] = [Duration::from_secs(1), Duration::from_secs(60)];

/// Leaves the schedules that `found_by` finds for `ids` due for a hand-off since `changed_at`, and
/// has their calendars drawn again; with a `project_id`, those of that project alone. `found_by`
/// reads the ids of schedules in its first column, for the ids at `$1`.
///
/// A database that takes no write now is asked again in the background until it does: whoever
/// made the change does not wait for it.
pub async fn leave_due(
    pool: &PgPool,
    project_id: Option<Uuid>,
    found_by: &'static str,
    ids: &[Uuid],
    changed_at: DateTime<Utc>,
) {
    if is_left_due(pool, project_id, found_by, ids, changed_at).await {
        return;
    }
    let (pool, ids) = (pool.clone(), ids.to_vec());
    requests::spawn(async move {
        let [mut wait, longest] = WAITS;
        loop {
            tokio::time::sleep(wait).await;
            if is_left_due(&pool, project_id, found_by, &ids, changed_at).await {
                return;
            }
            wait = wait.saturating_mul(2).min(longest);
        }
    });
}

/// Whether the database took it.
async fn is_left_due(
    pool: &PgPool,
    project_id: Option<Uuid>,
    found_by: &'static str,
    ids: &[Uuid],
    changed_at: DateTime<Utc>,
) -> bool {
    let left = sqlx::query(AssertSqlSafe(format!(
        r#"UPDATE "OnCallDutyPolicySchedule"
           SET "rosterHandoffAt" = LEAST("rosterHandoffAt", $2),
               "shiftConfigVersion" = COALESCE("shiftConfigVersion", 0) + 1
           WHERE "deletedAt" IS NULL AND ($3::uuid IS NULL OR "projectId" = $3)
             AND "_id" IN (SELECT schedule FROM ({found_by}) AS found(schedule))"#
    )))
    .bind(ids)
    .bind(changed_at)
    .bind(project_id)
    .execute(pool)
    .await;
    if let Err(error) = &left {
        tracing::error!(?ids, %error, "On-call schedules that changed could not be left for the job that hands them over; it is tried again until it is done");
    }
    left.is_ok()
}
