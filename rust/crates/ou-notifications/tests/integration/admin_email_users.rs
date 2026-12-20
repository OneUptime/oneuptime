//! The users a master admin's broadcast goes to, read a page at a time as Node's
//! `UserService.findBy` reads them for it, over a fresh database holding the Node release's
//! schema (`OU_TEST_PG_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES` is set).

use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_notifications::router::admin_email::{PgUserEmails, UserEmails};
use std::collections::BTreeSet;
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[tokio::test]
async fn the_users_are_read_a_page_at_a_time_and_the_deleted_are_not() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    for (n, deleted_at) in [(1, "NULL"), (2, "NULL"), (3, "NULL"), (4, "now()")] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO \"User\" (_id, version, email, slug, \"deletedAt\") VALUES ('00000000-0000-4000-8000-00000000000{n}', 1, 'user{n}@acme.test', 'user{n}', {deleted_at})"
        )))
        .execute(&pool)
        .await?;
    }
    let users = PgUserEmails::new(Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    )));

    let first = users.page(0, 2).await?;
    let rest = users.page(2, 2).await?;
    assert_eq!((first.len(), rest.len()), (2, 1));
    let read: BTreeSet<Option<String>> = first.into_iter().chain(rest).collect();
    let expected: BTreeSet<Option<String>> = (1..=3)
        .map(|n| Some(format!("user{n}@acme.test")))
        .collect();
    assert_eq!(read, expected);
    assert!(users.page(3, 2).await?.is_empty());
    Ok(())
}
