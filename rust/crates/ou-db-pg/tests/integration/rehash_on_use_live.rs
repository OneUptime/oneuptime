//! `RehashOnUse` against a real PostgreSQL (`OU_TEST_PG_URL`; skipped
//! without it unless `OU_TEST_REQUIRE_SERVICES=1`): what is left on a
//! rotation's list of credentials still to hash again once one is
//! presented, and what is stored for one found under the previous secret,
//! as Node's `RehashOnUse` leaves them.

use ou_db_pg::rehash_on_use::{RehashOnUse, MARKED_FOR_MS, PENDING_REHASH_TABLE};
use sqlx::PgPool;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const SECRET: &str = "the-secret-now";
const PREVIOUS: &str = "the-secret-before";
const USER: &str = "0e000000-0000-4000-8000-000000000001";
const OTHER_USER: &str = "0e000000-0000-4000-8000-000000000002";
const ZERO: &str = "00000000-0000-0000-0000-000000000000";

/// Lists the credential in `table`'s `column` of the row `id` as still to
/// hash again, as a rotation's start does.
async fn list(pool: &PgPool, table: &str, column: &str, id: &str) -> TestResult {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "{PENDING_REHASH_TABLE}" ("version", "credentialTable", "credentialColumn", "credentialId")
           VALUES (1, $1, $2, $3::uuid)"#
    )))
    .bind(table)
    .bind(column)
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

/// The credentials still to hash again, in order.
async fn listed(pool: &PgPool) -> Result<Vec<(String, String, String)>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT "credentialTable", "credentialColumn", "credentialId"::text
           FROM "{PENDING_REHASH_TABLE}" ORDER BY 1, 2, 3"#
    )))
    .fetch_all(pool)
    .await
}

fn entry(table: &str, column: &str, id: &str) -> (String, String, String) {
    (table.to_string(), column.to_string(), id.to_string())
}

/// A clock the test moves.
fn clock(at: &Arc<AtomicI64>) -> Arc<dyn Fn() -> i64 + Send + Sync> {
    let at = Arc::clone(at);
    Arc::new(move || at.load(Ordering::SeqCst))
}

async fn master_api_key(pool: &PgPool) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(r#"SELECT "masterApiKey" FROM "GlobalConfig" WHERE "_id" = $1::uuid"#)
        .bind(ZERO)
        .fetch_one(pool)
        .await
}

/// While a rotation is on, a credential presented is taken off the list,
/// and only that one.
#[tokio::test]
async fn a_credential_presented_is_taken_off_the_list_while_a_rotation_is_on() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    list(&pool, "User", "password", USER).await?;
    list(&pool, "User", "password", OTHER_USER).await?;
    list(&pool, "ApiKey", "apiKey", USER).await?;
    let rehash = RehashOnUse::new(pool.clone(), SECRET, Some(PREVIOUS));
    assert_eq!(rehash.previous_secret(), Some(PREVIOUS));

    rehash.mark_presented("User", "password", USER).await;
    assert_eq!(
        listed(&pool).await?,
        vec![
            entry("ApiKey", "apiKey", USER),
            entry("User", "password", OTHER_USER),
        ]
    );
    Ok(())
}

/// Without a rotation - no previous secret, an empty one, or the secret
/// itself - nothing is taken off.
#[tokio::test]
async fn without_a_rotation_nothing_is_taken_off() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    list(&pool, "User", "password", USER).await?;
    for previous in [None, Some(""), Some(SECRET)] {
        let rehash = RehashOnUse::new(pool.clone(), SECRET, previous);
        assert_eq!(rehash.previous_secret(), None, "{previous:?}");
        rehash.mark_presented("User", "password", USER).await;
        assert_eq!(listed(&pool).await?, vec![entry("User", "password", USER)]);
    }
    Ok(())
}

/// A credential taken off the list is not taken off again for ten minutes:
/// listed again meanwhile, it stays listed until then.
#[tokio::test]
async fn a_credential_is_taken_off_once_in_ten_minutes() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let at = Arc::new(AtomicI64::new(1_000));
    let rehash = RehashOnUse::new(pool.clone(), SECRET, Some(PREVIOUS)).with_clock(clock(&at));
    list(&pool, "User", "password", USER).await?;
    rehash.mark_presented("User", "password", USER).await;
    assert!(listed(&pool).await?.is_empty());

    list(&pool, "User", "password", USER).await?;
    at.store(1_000 + MARKED_FOR_MS - 1, Ordering::SeqCst);
    rehash.mark_presented("User", "password", USER).await;
    assert_eq!(listed(&pool).await?, vec![entry("User", "password", USER)]);

    at.store(1_000 + MARKED_FOR_MS, Ordering::SeqCst);
    rehash.mark_presented("User", "password", USER).await;
    assert!(listed(&pool).await?.is_empty());
    Ok(())
}

/// A credential that could not be taken off is not remembered as taken
/// off: the next time it is presented, it is.
#[tokio::test]
async fn a_credential_that_could_not_be_taken_off_is_taken_off_next_time() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let rehash = RehashOnUse::new(pool.clone(), SECRET, Some(PREVIOUS));
    list(&pool, "User", "password", USER).await?;
    let away = |from: &str, to: &str| format!(r#"ALTER TABLE "{from}" RENAME TO "{to}""#);
    sqlx::query(sqlx::AssertSqlSafe(away(
        PENDING_REHASH_TABLE,
        "PendingRehashAway",
    )))
    .execute(&pool)
    .await?;
    rehash.mark_presented("User", "password", USER).await;
    sqlx::query(sqlx::AssertSqlSafe(away(
        "PendingRehashAway",
        PENDING_REHASH_TABLE,
    )))
    .execute(&pool)
    .await?;
    assert_eq!(listed(&pool).await?, vec![entry("User", "password", USER)]);

    rehash.mark_presented("User", "password", USER).await;
    assert!(listed(&pool).await?.is_empty());
    Ok(())
}

/// A credential found under the previous secret is stored as its hash
/// under the current one and taken off the list; one changed since it was
/// found is left as it is now, and is still taken off.
#[tokio::test]
async fn a_hash_under_the_previous_secret_is_stored_under_the_current_one() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let stored = sqlx::query(
        r#"UPDATE "GlobalConfig" SET "masterApiKey" = 'hash-before' WHERE "_id" = $1::uuid"#,
    )
    .bind(ZERO)
    .execute(&pool)
    .await?;
    assert_eq!(stored.rows_affected(), 1);
    list(&pool, "GlobalConfig", "masterApiKey", ZERO).await?;
    let rehash = RehashOnUse::new(pool.clone(), SECRET, Some(PREVIOUS));

    rehash
        .replace_hash(
            "GlobalConfig",
            "masterApiKey",
            ZERO,
            "hash-before",
            "hash-now",
        )
        .await;
    assert_eq!(master_api_key(&pool).await?.as_deref(), Some("hash-now"));
    assert!(listed(&pool).await?.is_empty());

    list(&pool, "GlobalConfig", "masterApiKey", ZERO).await?;
    let fresh = RehashOnUse::new(pool.clone(), SECRET, Some(PREVIOUS));
    fresh
        .replace_hash(
            "GlobalConfig",
            "masterApiKey",
            ZERO,
            "hash-before",
            "hash-later",
        )
        .await;
    assert_eq!(master_api_key(&pool).await?.as_deref(), Some("hash-now"));
    assert!(listed(&pool).await?.is_empty());
    Ok(())
}

/// A hash that could not be stored is logged, and the credential stays on
/// the list.
#[tokio::test]
async fn a_hash_that_could_not_be_stored_leaves_the_credential_listed() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    list(&pool, "Odd\"Table", "secret", USER).await?;
    let rehash = RehashOnUse::new(pool.clone(), SECRET, Some(PREVIOUS));
    rehash
        .replace_hash("Odd\"Table", "secret", USER, "hash-before", "hash-now")
        .await;
    assert_eq!(
        listed(&pool).await?,
        vec![entry("Odd\"Table", "secret", USER)]
    );
    Ok(())
}

/// What it prints says whether a rotation is on, never the secret.
#[tokio::test]
async fn the_secret_is_not_printed() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let printed = format!(
        "{:?}",
        RehashOnUse::new(pool.clone(), SECRET, Some(PREVIOUS))
    );
    assert_eq!(printed, "RehashOnUse { is_rotating: true, .. }");
    let printed = format!("{:?}", RehashOnUse::new(pool, SECRET, None));
    assert_eq!(printed, "RehashOnUse { is_rotating: false, .. }");
    Ok(())
}
