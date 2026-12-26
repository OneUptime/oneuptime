//! The command plan a fix keeps, changed by whoever runs it, undoes it or watches it.
//!
//! Each change is made on the plan as it is stored, under its row's lock, so that a plan's run
//! and its undo, which can overlap, never write over each other (Node's
//! `CommandPlanExecutor.lockPlan` and `mergePlans`).

use sqlx::{PgConnection, PgPool, Row};
use uuid::Uuid;

use super::command_plan::CommandPlan;
use super::suggestion::{Suggestion, SuggestionStatus, VerificationStatus, COLUMNS};

/// A fix and its commands, held by the transaction they were read in.
pub(super) struct Held {
    /// The fix.
    pub(super) fix: Suggestion,
    /// Its commands.
    pub(super) plan: CommandPlan,
    /// Whether it was approved and is still watched: nobody settled it yet.
    pub(super) is_open: bool,
}

/// Holds the fix `id` and its plan until `connection`'s transaction ends; none when it is gone,
/// or keeps no plan this server can act on.
pub(super) async fn hold(
    connection: &mut PgConnection,
    id: Uuid,
) -> Result<Option<Held>, sqlx::Error> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT {COLUMNS}, s."status", s."verificationStatus",
                  COALESCE(s."verificationDeadlineAt" > now(), TRUE) AS "isInWindow"
           FROM "AutoRemediationSuggestion" s
           WHERE s."_id" = $1 AND s."deletedAt" IS NULL
           FOR UPDATE"#
    )))
    .bind(id)
    .fetch_optional(connection)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let fix = Suggestion::of_row(&row)?;
    let Some(plan) = CommandPlan::parse(fix.command_plan.as_ref()) else {
        return Ok(None);
    };
    let status: String = row.try_get("status")?;
    let verification: Option<String> = row.try_get("verificationStatus")?;
    Ok(Some(Held {
        is_open: status == SuggestionStatus::Approved.as_str()
            && verification.as_deref() == Some(VerificationStatus::Pending.as_str())
            && row.try_get::<bool, _>("isInWindow")?,
        fix,
        plan,
    }))
}

/// Writes `plan` on the fix `id`, held by `connection`'s transaction.
pub(super) async fn write(
    connection: &mut PgConnection,
    id: Uuid,
    plan: &CommandPlan,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "AutoRemediationSuggestion"
           SET "commandPlan" = $2, "updatedAt" = now(), "version" = "version" + 1
           WHERE "_id" = $1"#,
    )
    .bind(id)
    .bind(plan.to_json())
    .execute(connection)
    .await?;
    Ok(())
}

/// Takes the plan off the fix `id`: nothing of it ran.
pub(super) async fn clear(connection: &mut PgConnection, id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "AutoRemediationSuggestion"
           SET "commandPlan" = NULL, "updatedAt" = now(), "version" = "version" + 1
           WHERE "_id" = $1"#,
    )
    .bind(id)
    .execute(connection)
    .await?;
    Ok(())
}

/// Changes the plan of the fix `id` as it is stored now by `change`: the plan after it, or none
/// when there is none to change.
pub(super) async fn change(
    pool: &PgPool,
    id: Uuid,
    change: impl FnOnce(&mut CommandPlan),
) -> Result<Option<CommandPlan>, sqlx::Error> {
    let mut transaction = pool.begin().await?;
    let Some(Held { mut plan, .. }) = hold(&mut transaction, id).await? else {
        return Ok(None);
    };
    change(&mut plan);
    write(&mut transaction, id, &plan).await?;
    transaction.commit().await?;
    Ok(Some(plan))
}
