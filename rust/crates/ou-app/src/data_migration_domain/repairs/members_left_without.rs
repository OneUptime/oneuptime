//! Members of projects whom no page could reach (`Repair:MembersWhomNoPageCouldReach`, #18856).
//!
//! A membership was saved first, and what a member starts with after it: their email method, its
//! on-call rules, the reminder of their shifts and their notification settings. Whoever joined
//! while the server stopped, or the database failed for a moment, was left without all of it.

use ou_auth::default_notification_settings::SETTINGS_OF_WHO_IS_SET_UP;
use ou_auth::member_set_up::NewMember;
use ou_jobs::PgJobQueue;
use ou_workers::ExecutorDeps;
use uuid::Uuid;

/// Has a job give each of them what they lack ([`NewMember::left_without`]).
pub(super) async fn set_up(deps: &ExecutorDeps) -> Result<(), String> {
    let queue = PgJobQueue::new(deps.pool.clone());
    queue
        .ensure_schema()
        .await
        .map_err(|error| error.to_string())?;
    let members = queue_jobs(deps).await.map_err(|error| error.to_string())?;
    tracing::info!(
        members,
        "Members of projects whom no page could reach get an email method, on-call rules and notification settings."
    );
    Ok(())
}

/// One for each of them, all in one transaction. Answers how many.
async fn queue_jobs(deps: &ExecutorDeps) -> Result<usize, sqlx::Error> {
    let mut write = deps.pool.begin().await?;
    let members: Vec<(Uuid, Uuid)> = sqlx::query_as(
        r#"SELECT DISTINCT m."projectId", m."userId"
           FROM "TeamMember" m
           JOIN "User" u ON u."_id" = m."userId"
           JOIN "Project" p ON p."_id" = m."projectId"
           WHERE m."hasAcceptedInvitation" = TRUE AND u."isEmailVerified" = TRUE
             AND m."deletedAt" IS NULL AND u."deletedAt" IS NULL AND p."deletedAt" IS NULL
             AND NOT EXISTS (
                 SELECT 1 FROM "UserNotificationSetting" s
                 WHERE s."projectId" = m."projectId" AND s."userId" = m."userId"
                   AND s."eventType" = ANY($1::text[]) AND s."deletedAt" IS NULL)"#,
    )
    .bind(&SETTINGS_OF_WHO_IS_SET_UP[..])
    .fetch_all(&mut *write)
    .await?;
    for (project, user) in &members {
        NewMember::left_without(*project, *user)
            .queue_on(&mut write)
            .await?;
    }
    write.commit().await?;
    Ok(members.len())
}
