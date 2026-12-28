//! Accepted project members created without a password and left unverified on self-hosted
//! installations (`Repair:InvitedMembersVerifiedWithoutBilling`, #21690).
//!
//! Earlier builds wrote `isEmailVerified = false` when inviting, directly adding, or importing a
//! user by email even when billing was off (`BILLING_ENABLED=false`). Without a verified address,
//! default notification settings, rules, email methods, and shift reminders were never created
//! for them, and setting a password for them still failed sign-in with "Email is not verified".

use ou_auth::default_notification_settings::SETTINGS_OF_WHO_IS_SET_UP;
use ou_auth::member_set_up::NewMember;
use ou_workers::ExecutorDeps;
use std::collections::BTreeSet;
use uuid::Uuid;

/// Marks affected self-hosted members verified and queues default notification setup jobs for
/// every project membership where they lack notification settings. No-op when billing is enabled.
pub(super) async fn verify_and_set_up(deps: &ExecutorDeps) -> Result<(), String> {
    if crate::billing_enabled(&deps.env) {
        return Ok(());
    }
    let (users, memberships) = repair_in_transaction(deps)
        .await
        .map_err(|error| error.to_string())?;
    tracing::info!(
        users,
        memberships,
        "Verified self-hosted invited members left unverified and queued missing notification setup."
    );
    Ok(())
}

async fn repair_in_transaction(deps: &ExecutorDeps) -> Result<(usize, usize), sqlx::Error> {
    let mut write = deps.pool.begin().await?;
    let affected: Vec<(Uuid, Uuid)> = sqlx::query_as(
        r#"SELECT DISTINCT m."projectId", m."userId"
           FROM "TeamMember" m
           JOIN "User" u ON u."_id" = m."userId"
           JOIN "Project" p ON p."_id" = m."projectId"
           WHERE m."hasAcceptedInvitation" = TRUE
             AND COALESCE(u."isEmailVerified", FALSE) = FALSE
             AND (u."password" IS NULL OR BTRIM(u."password") = '')
             AND m."deletedAt" IS NULL
             AND u."deletedAt" IS NULL
             AND p."deletedAt" IS NULL"#,
    )
    .fetch_all(&mut *write)
    .await?;

    if affected.is_empty() {
        write.commit().await?;
        return Ok((0, 0));
    }

    let user_ids: Vec<Uuid> = affected
        .iter()
        .map(|(_, user_id)| *user_id)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();

    sqlx::query(
        r#"UPDATE "User"
           SET "isEmailVerified" = TRUE,
               "updatedAt" = now()
           WHERE "_id" = ANY($1::uuid[])
             AND COALESCE("isEmailVerified", FALSE) = FALSE
             AND "deletedAt" IS NULL"#,
    )
    .bind(&user_ids)
    .execute(&mut *write)
    .await?;

    let missing_setup: Vec<(Uuid, Uuid)> = sqlx::query_as(
        r#"SELECT DISTINCT m."projectId", m."userId"
           FROM "TeamMember" m
           JOIN "Project" p ON p."_id" = m."projectId"
           WHERE m."userId" = ANY($1::uuid[])
             AND m."hasAcceptedInvitation" = TRUE
             AND m."deletedAt" IS NULL
             AND p."deletedAt" IS NULL
             AND NOT EXISTS (
                 SELECT 1 FROM "UserNotificationSetting" s
                 WHERE s."projectId" = m."projectId"
                   AND s."userId" = m."userId"
                   AND s."eventType" = ANY($2::text[])
                   AND s."deletedAt" IS NULL
             )"#,
    )
    .bind(&user_ids)
    .bind(&SETTINGS_OF_WHO_IS_SET_UP[..])
    .fetch_all(&mut *write)
    .await?;

    for (project, user) in &missing_setup {
        NewMember::left_without(*project, *user)
            .queue_on(&mut write)
            .await?;
    }

    write.commit().await?;
    Ok((user_ids.len(), missing_setup.len()))
}
