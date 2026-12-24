//! How often a step OneUptime AI is about to take held on the project's cases like this one: those
//! the same rule opened, where the same kind of step was done and checked
//! (Node's `SecurityCaseAiTrackRecordReader`). "It held on 14 of 15 similar cases."

use super::limits::ActionKind;
use crate::security_case_step_checks::response_plan::RESPONSE_STEP_KINDS as KINDS;
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// The most cases of the rule it goes by, the latest.
const MAX_CASES: i64 = 500;

/// How a kind of step went on cases like this one (`SecurityCaseAiTrackRecord`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct TrackRecord {
    /// The cases where it was done and checked.
    pub(super) similar: i64,
    /// Of those, the ones where it held.
    pub(super) held: i64,
}

/// The step of the plan a kind of action does, for those a check follows
/// (`SECURITY_CASE_AI_TRACKED_STEP_KINDS`).
const fn step_kind(kind: ActionKind) -> Option<&'static str> {
    match kind {
        ActionKind::BlockAddress => Some(KINDS.block_ip),
        ActionKind::ContainAccount => Some(KINDS.user),
        ActionKind::ContainHost => Some(KINDS.host),
        ActionKind::RequestCodeFix => Some(KINDS.fix_public_app),
        _ => None,
    }
}

/// How `kind` went on the other cases `rule_id` opened; `None` when no step follows from it, none
/// of them had it checked, or it cannot be read, which is only not said then.
pub(super) async fn read(
    pool: &PgPool,
    project_id: Uuid,
    case_id: Uuid,
    rule_id: Uuid,
    kind: ActionKind,
) -> Option<TrackRecord> {
    let step_kind = step_kind(kind)?;
    let read = sqlx::query(
        r#"WITH "similar" AS (
               SELECT DISTINCT d."securityCaseId"
                 FROM (SELECT "securityCaseId"
                         FROM "SecurityDetection"
                        WHERE "projectId" = $1 AND "detectionRuleId" = $2
                          AND "securityCaseId" IS NOT NULL AND "securityCaseId" <> $3
                          AND "deletedAt" IS NULL
                        ORDER BY "createdAt" DESC
                        LIMIT $5) d
           ), "checked" AS (
               SELECT c."securityCaseId", BOOL_AND(c."state" = 'Verified') AS "held"
                 FROM "SecurityCaseStepCheck" c
                 JOIN "similar" USING ("securityCaseId")
                WHERE c."projectId" = $1 AND c."state" IN ('Verified', 'Regressed')
                  AND (c."stepKey" = $4 OR starts_with(c."stepKey", $4 || ':'))
                  AND c."deletedAt" IS NULL
                GROUP BY c."securityCaseId"
           )
           SELECT COUNT(*) AS "similar", COUNT(*) FILTER (WHERE "held") AS "held" FROM "checked""#,
    )
    .bind(project_id)
    .bind(rule_id)
    .bind(case_id)
    .bind(step_kind)
    .bind(MAX_CASES)
    .fetch_one(pool)
    .await
    .and_then(|row| {
        Ok(TrackRecord {
            similar: row.try_get("similar")?,
            held: row.try_get("held")?,
        })
    });
    match read {
        Ok(record) => (record.similar > 0).then_some(record),
        Err(error) => {
            tracing::error!(%project_id, %case_id, %error, "OneUptime AI could not read how a step went on cases like this one");
            None
        }
    }
}
