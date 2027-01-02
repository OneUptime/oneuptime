//! Ending what people agreed to when they let a project's single sign-on sign them in
//! (`UserProjectSsoConsent`).
//!
//! An emailed link that asks for a consent is a row of the table too, kept as a deleted one until
//! somebody answers it. So both end for good, here, and not with a delete that leaves out the
//! rows deleted already.

use sqlx::PgExecutor;
use uuid::Uuid;

/// Ends every consent the accounts `users` gave, and every link that asks them for one: each
/// project's provider asks their mailbox again.
pub async fn end_consents_of(
    executor: impl PgExecutor<'_>,
    users: &[Uuid],
) -> Result<(), sqlx::Error> {
    let ended = sqlx::query(r#"DELETE FROM "UserProjectSsoConsent" WHERE "userId" = ANY($1)"#);
    ended.bind(users).execute(executor).await.map(|_| ())
}

/// Ends every link that asks `user` to let a provider of `project` sign them in.
pub async fn end_links_into(
    executor: impl PgExecutor<'_>,
    project: Uuid,
    user: Uuid,
) -> Result<(), sqlx::Error> {
    let ended = sqlx::query(
        r#"DELETE FROM "UserProjectSsoConsent"
           WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NOT NULL"#,
    );
    let ended = ended.bind(project).bind(user).execute(executor);
    ended.await.map(|_| ())
}
