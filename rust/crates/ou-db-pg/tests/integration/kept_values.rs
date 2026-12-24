//! What a server without Valkey keeps in PostgreSQL (`ou_db_pg::kept_values`, #17552, #17582).

use std::time::Duration;

use ou_cache::{AtomicCacheBackend, CacheBackend, CacheStructures, KeptSets, LocalCacheBackend};
use ou_db_pg::kept_values::PgKeptValues;
use ou_db_pg::seal::Seal;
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

/// The values of a namespace that holds secrets are never in the database as they are, and are
/// read again with the key before while the server's secret is replaced.
#[tokio::test]
async fn a_value_that_holds_a_secret_is_kept_sealed() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let server = |secret: &str, previous: Option<&str>| {
        let seal = Seal::new(secret, previous.map(str::to_string));
        PgKeptValues::new(pool.clone()).sealing(seal, &["webhook"])
    };
    let first = server("one", None);
    for key in ["webhook:1", "webhook-2", "webhooks-3"] {
        first.set(key, "signed with 42".to_string(), HOUR).await?;
    }
    let again = first.set_if_absent("webhook:1", "another".to_string(), HOUR);
    assert!(!again.await?);
    let stored: Vec<(String, String)> =
        sqlx::query_as(r#"SELECT "key", "value" FROM "ou_kept_values" ORDER BY "key""#)
            .fetch_all(&pool)
            .await?;
    for (key, value) in &stored {
        let is_as_it_was = value.contains("signed with 42");
        assert_eq!(is_as_it_was, key == "webhooks-3", "{key}");
    }
    assert_eq!(stored.len(), 3);

    let after_a_new_secret = server("two", Some("one"));
    let value = after_a_new_secret.get("webhook:1").await?;
    assert_eq!(value.as_deref(), Some("signed with 42"));
    let is_deleted = after_a_new_secret.delete_if_value("webhook:1", "another");
    assert!(!is_deleted.await?);
    let is_deleted = after_a_new_secret.delete_if_value("webhook:1", "signed with 42");
    assert!(is_deleted.await?);
    assert_eq!(after_a_new_secret.get("webhook:1").await?, None);

    let with_another_secret = server("three", None);
    assert!(with_another_secret.get("webhook-2").await.is_err());
    let taken = after_a_new_secret.take("webhook-2").await?;
    assert_eq!(taken.as_deref(), Some("signed with 42"));
    Ok(())
}

/// The members of a set outlive the server too, each until its own time is over.
#[tokio::test]
async fn a_set_is_kept_for_the_next_server() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let members = |names: &[&str]| {
        names
            .iter()
            .map(|name| name.to_string())
            .collect::<Vec<_>>()
    };
    let first = PgKeptValues::new(pool.clone());
    first
        .add_members("erased", &members(&["1", "2", "2"]), HOUR)
        .await?;
    first
        .add_members("erased", &members(&["2", "3"]), HOUR)
        .await?;
    first.add_members("others", &members(&["4"]), HOUR).await?;
    first.add_members("others", &[], HOUR).await?;

    let next = PgKeptValues::new(pool.clone());
    let mut erased = next.members("erased").await?;
    erased.sort();
    assert_eq!(erased, ["1", "2", "3"]);
    assert!(next.has_member("erased", "3").await?);
    assert!(!next.has_member("erased", "4").await?);
    next.remove_members("erased", &members(&["1", "4"])).await?;
    sqlx::query(r#"UPDATE "ou_kept_members" SET "expires_at" = now() WHERE "member" = '2'"#)
        .execute(&pool)
        .await?;
    assert_eq!(next.members("erased").await?, ["3"]);
    assert!(!next.has_member("erased", "2").await?);
    assert!(next.has_member("others", "4").await?);
    next.delete("others").await?;
    assert!(next.members("others").await?.is_empty());

    // The one whose time is over goes with the first write of a server.
    let rows = r#"SELECT count(*) FROM "ou_kept_members""#;
    assert_eq!(
        sqlx::query_scalar::<_, i64>(rows).fetch_one(&pool).await?,
        2
    );
    next.add_members("others", &members(&["5"]), HOUR).await?;
    assert_eq!(
        sqlx::query_scalar::<_, i64>(rows).fetch_one(&pool).await?,
        2
    );
    Ok(())
}

/// The id of a recorded session is as the browser made it up, and has to be erased all the same.
#[tokio::test]
async fn a_set_takes_an_id_with_a_zero_character() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let kept = PgKeptValues::new(pool);
    let (plain, odd) = ("1".to_string(), "made\0up".to_string());
    kept.add_members("erased", &[plain.clone(), odd.clone()], HOUR)
        .await?;
    assert!(kept.has_member("erased", &odd).await?);
    kept.remove_members("erased", std::slice::from_ref(&odd))
        .await?;
    assert!(!kept.has_member("erased", &odd).await?);
    assert_eq!(kept.members("erased").await?, [plain]);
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

    // Its sets too, and what is sealed, opened. What was sealed with another secret stays here.
    let sealing = |secret: &str| {
        PgKeptValues::new(pool.clone()).sealing(Seal::new(secret, None), &["webhook"])
    };
    let (before, now) = (sealing("one"), sealing("two"));
    before.set("webhook-1", "1".to_string(), HOUR).await?;
    now.set("webhook-2", "2".to_string(), HOUR).await?;
    let members: Vec<String> = (0..700).map(|member| member.to_string()).collect();
    now.add_members("erased", &members, HOUR).await?;
    assert_eq!(now.hand_over_to(&valkey).await?, 701);
    assert_eq!(valkey.get("webhook-1").await?, None);
    assert_eq!(valkey.get("webhook-2").await?.as_deref(), Some("2"));
    assert_eq!(valkey.set_members("erased").await?.len(), 700);
    assert!(now.members("erased").await?.is_empty());
    assert_eq!(before.get("webhook-1").await?.as_deref(), Some("1"));
    Ok(())
}
