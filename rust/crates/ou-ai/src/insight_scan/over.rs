//! What is over: an insight whose problem has stopped ends by itself.
//!
//! It is resolved, and its evidence says why (`closedBecause`). Nobody judged it, so it gets no
//! verdict, and what comes back is filed anew. What does not end:
//!
//! - what nobody looked for: a kind of insight whose look is off, was not due, is silenced or
//!   failed, a service that waits for its turn, and what was not found while OneUptime received
//!   nothing;
//! - what a person confirmed, and what has a fix on its way. What a person brought back counts
//!   from then on;
//! - what others wait behind, as long as one of them is found. What waits behind another one ends
//!   with that one ([`super::attention`]).

use chrono::{DateTime, Utc};
use ou_workers::receiving_coverage::ReceivingCoverage;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::store::{STATUS_ACTION_REQUIRED, STATUS_DETECTED, STATUS_RESOLVED};
use super::turns::{turn_of_finding, StillFound};
use super::NEW_EXCEPTION;
use crate::telemetry_ai::lanes::TelemetryAiLane;

/// For how many days a problem is found no more until it is over: a week and a day, so that what
/// fails once a week goes on.
pub(super) const OVER_AFTER_DAYS: i64 = 8;

/// The statuses of an insight that may end by itself.
const MAY_END: [&str; 2] = [STATUS_DETECTED, STATUS_ACTION_REQUIRED];

/// `evidence.closedBecause`: its problem was found no more.
const NOT_FOUND: &str = "NotFound";
/// `evidence.closedBecause`: somebody resolved or archived its exception.
const EXCEPTION_CLOSED: &str = "ExceptionClosed";

/// An open insight whose problem is over.
struct Over {
    id: Uuid,
    /// When it was found last.
    found_at: DateTime<Utc>,
    /// When a person said something about it last.
    answered_at: Option<DateTime<Utc>>,
    because: &'static str,
}

/// Ends the project's insights whose problem is over, and says how many. `looked_for` are the
/// kinds of insights that the scan's looks found, or did not find, just now.
pub(super) async fn end_what_is_over(
    pool: &PgPool,
    receiving: &ReceivingCoverage,
    project_id: Uuid,
    looked_for: &[&'static str],
    still_found: &StillFound,
) -> Result<u64, sqlx::Error> {
    let now = Utc::now();
    let found_before = receiving
        .get_silence_cutoff(OVER_AFTER_DAYS * 24 * 60, now)
        .await?;
    let turn = turn_of_finding();
    // When its exception was raised last counts too: nobody may have looked for a while.
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"WITH unended AS (
             SELECT i."_id", i."insightType", i."humanVerdict", i."humanVerdictAt",
                    {turn} AS "turn", i."evidence" ->> 'relatedTo' AS "relatedTo",
                    GREATEST(i."lastSeenAt", CASE WHEN i."insightType" = $5
                                                  THEN e."lastSeenAt" END) AS "foundAt",
                    COALESCE(i."humanVerdictAt" IS NULL AND (e."isResolved" OR e."isArchived"),
                             FALSE) AS "isExceptionClosed"
               FROM "AIInsight" i
               LEFT JOIN "TelemetryException" e ON e."_id" = i."telemetryExceptionId"
              WHERE i."projectId" = $1 AND i."status" = ANY($2) AND i."deletedAt" IS NULL)
           SELECT "_id", "insightType", "humanVerdictAt", "turn", "foundAt", "isExceptionClosed"
             FROM unended
            WHERE "isExceptionClosed"
               OR ("insightType" = ANY($3) AND GREATEST("foundAt", "humanVerdictAt") < $4
                   AND "humanVerdict" IS DISTINCT FROM 'Confirmed' AND "relatedTo" IS NULL
                   AND NOT EXISTS (SELECT 1 FROM unended waits
                                    WHERE waits."relatedTo" = unended."_id"::text
                                      AND waits."foundAt" >= $4))"#
    )))
    .bind(project_id)
    .bind(&MAY_END[..])
    .bind(looked_for)
    .bind(found_before)
    .bind(NEW_EXCEPTION)
    .fetch_all(pool)
    .await?;
    let mut over = Vec::new();
    for row in &rows {
        let insight_type: String = row.try_get("insightType")?;
        let turn: Option<String> = row.try_get("turn")?;
        let found_at: DateTime<Utc> = row.try_get("foundAt")?;
        let had_its_turn = || {
            TelemetryAiLane::of_insight_type(&insight_type)
                .is_none_or(|lane| found_at < still_found.since(lane, turn.as_deref(), now))
        };
        let is_exception_closed: bool = row.try_get("isExceptionClosed")?;
        let because = if is_exception_closed {
            EXCEPTION_CLOSED
        } else if had_its_turn() {
            NOT_FOUND
        } else {
            continue;
        };
        over.push(Over {
            id: row.try_get("_id")?,
            found_at,
            answered_at: row.try_get("humanVerdictAt")?,
            because,
        });
    }
    end(pool, &over).await
}

/// Resolves them. One that a person closed, or said something about, meanwhile stays as it is.
async fn end(pool: &PgPool, over: &[Over]) -> Result<u64, sqlx::Error> {
    if over.is_empty() {
        return Ok(0);
    }
    let ended = sqlx::query(
        r#"UPDATE "AIInsight" i
           SET "status" = $5, "lastSeenAt" = ended."foundAt", "updatedAt" = NOW(),
               "evidence" = COALESCE(i."evidence", '{}'::jsonb)
                            || jsonb_build_object('closedBecause', ended."because")
           FROM UNNEST($1::uuid[], $2::timestamptz[], $3::timestamptz[], $4::text[])
                AS ended("id", "foundAt", "answeredAt", "because")
           WHERE i."_id" = ended."id" AND i."status" = ANY($6) AND i."deletedAt" IS NULL
             AND i."humanVerdictAt" IS NOT DISTINCT FROM ended."answeredAt""#,
    )
    .bind(over.iter().map(|it| it.id).collect::<Vec<_>>())
    .bind(over.iter().map(|it| it.found_at).collect::<Vec<_>>())
    .bind(over.iter().map(|it| it.answered_at).collect::<Vec<_>>())
    .bind(over.iter().map(|it| it.because).collect::<Vec<_>>())
    .bind(STATUS_RESOLVED)
    .bind(&MAY_END[..])
    .execute(pool)
    .await?;
    Ok(ended.rows_affected())
}

#[cfg(test)]
#[path = "over_tests.rs"]
mod tests;
