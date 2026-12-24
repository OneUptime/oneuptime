//! What a server without Valkey keeps in PostgreSQL (`ou_db_pg::kept_values`, #17552).

use std::time::Duration;

use ou_cache::{AtomicCacheBackend, CacheBackend, LocalCacheBackend};
use ou_db_pg::kept_values::PgKeptValues;
use ou_db_pg::testing::fresh_pool;
use sqlx::PgPool;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const HOUR: Duration = Duration::from_secs(60 * 60);

/// Moves the end of `key`'s time by `by`, an interval.
async fn move_its_end(pool: &PgPool, key: &str, by: &str) -> TestResult {
    sqlx::query(
        r#"UPDATE "ou_kept_values" SET "expires_at" = "expires_at" + $2::text::interval WHERE "key" = $1"#,
    )
    .bind(key)
    .bind(by)
    .execute(pool)
    .await?;
    Ok(())
}

async fn keys(pool: &PgPool) -> TestResult<Vec<String>> {
    Ok(
        sqlx::query_scalar(r#"SELECT "key" FROM "ou_kept_values" ORDER BY "key""#)
            .fetch_all(pool)
            .await?,
    )
}

#[tokio::test]
async fn a_value_is_kept_for_the_next_server_until_its_time_is_over() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let first = PgKeptValues::new(pool.clone());
    first.set("level-1", "alice".to_string(), HOUR).await?;
    first.set("level-1", "bob".to_string(), HOUR).await?;
    assert!(
        !first
            .set_if_absent("level-1", "carol".to_string(), HOUR)
            .await?
    );
    assert!(
        first
            .set_if_absent("level-2", "carol".to_string(), HOUR)
            .await?
    );
    drop(first);

    let next = PgKeptValues::new(pool.clone());
    assert_eq!(next.get("level-1").await?.as_deref(), Some("bob"));
    assert!(!next.delete_if_value("level-1", "alice").await?);
    assert!(next.delete_if_value("level-1", "bob").await?);
    assert_eq!(next.get("level-1").await?, None);
    assert_eq!(next.take("level-2").await?.as_deref(), Some("carol"));
    assert_eq!(next.take("level-2").await?, None);
    next.set("level-3", "dan".to_string(), HOUR).await?;
    next.delete("level-3").await?;
    assert_eq!(next.get("level-3").await?, None);

    // Over: as if it had never been there.
    next.set("level-4", "eve".to_string(), HOUR).await?;
    move_its_end(&pool, "level-4", "-1 hour").await?;
    assert_eq!(next.get("level-4").await?, None);
    assert_eq!(next.take("level-4").await?, None);
    assert!(!next.delete_if_value("level-4", "eve").await?);
    assert!(
        next.set_if_absent("level-4", "fay".to_string(), HOUR)
            .await?
    );
    assert_eq!(next.get("level-4").await?.as_deref(), Some("fay"));
    Ok(())
}

/// A server deletes what is over at its first write, and nothing that still has a second to go.
#[tokio::test]
async fn only_what_is_over_is_deleted() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let first = PgKeptValues::new(pool.clone());
    for key in ["over", "nearly-over", "new"] {
        first.set(key, "a page".to_string(), HOUR).await?;
    }
    move_its_end(&pool, "over", "-1 hour").await?;
    move_its_end(&pool, "nearly-over", "-59 minutes").await?;
    first.set("another", "a page".to_string(), HOUR).await?;
    assert_eq!(keys(&pool).await?.len(), 4, "once an hour is enough");

    let next = PgKeptValues::new(pool.clone());
    next.set("later", "a page".to_string(), HOUR).await?;
    assert_eq!(
        keys(&pool).await?,
        ["another", "later", "nearly-over", "new"]
    );
    Ok(())
}

/// "Nothing was under way" and "it cannot be read" are two answers.
#[tokio::test]
async fn a_read_that_fails_says_so() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let kept = PgKeptValues::new(pool.clone());
    pool.close().await;
    assert!(kept.get("level-1").await.is_err());
    assert!(kept.set("level-1", "bob".to_string(), HOUR).await.is_err());
    assert!(kept.delete("level-1").await.is_err());
    assert!(kept.take("level-1").await.is_err());
    Ok(())
}

/// A server that is given a Valkey goes on with what the one without it kept.
#[tokio::test]
async fn a_valkey_takes_over_what_was_kept_without_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let kept = PgKeptValues::new(pool.clone());
    for key in ["over", "level-1", "level-2"] {
        kept.set(key, "before".to_string(), HOUR).await?;
    }
    move_its_end(&pool, "over", "-1 hour").await?;
    let valkey = LocalCacheBackend::new(10);
    valkey.set("level-2", "since".to_string(), HOUR).await?;

    assert_eq!(kept.hand_over_to(&valkey).await?, 2);
    assert_eq!(valkey.get("level-1").await?.as_deref(), Some("before"));
    assert_eq!(valkey.get("level-2").await?.as_deref(), Some("since"));
    assert_eq!(valkey.get("over").await?, None);
    assert_eq!(kept.get("level-1").await?, None);
    assert_eq!(kept.hand_over_to(&valkey).await?, 0);
    Ok(())
}
