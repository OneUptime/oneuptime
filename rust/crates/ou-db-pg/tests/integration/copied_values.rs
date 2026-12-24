//! The copy in PostgreSQL of what a server without Valkey counts in its own memory, and what it
//! leaves there as it stops (`ou_db_pg::copied_values`, #17579, #17582).

use std::time::Duration;

use ou_cache::testing::each_server_cache;
use ou_cache::{CacheBackend, CopiedKey, CopiedValue};
use ou_db_pg::copied_values::PgCopiedValues;
use ou_db_pg::seal::Seal;
use ou_db_pg::testing::fresh_pool;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const HOUR: Duration = Duration::from_secs(60 * 60);

fn copy(key: &str, text: &str) -> CopiedKey {
    CopiedKey {
        key: key.to_string(),
        value: Some(CopiedValue {
            text: text.to_string(),
            left: HOUR,
        }),
    }
}

/// Each key's text, for a copy that has about an hour left.
fn texts(copies: Vec<CopiedKey>) -> Vec<(String, String)> {
    let mut texts: Vec<(String, String)> = copies
        .into_iter()
        .filter_map(|copy| Some((copy.key, copy.value?)))
        .filter(|(_, value)| value.left <= HOUR && value.left > HOUR / 2)
        .map(|(key, value)| (key, value.text))
        .collect();
    texts.sort();
    texts
}

#[tokio::test]
async fn the_next_server_reads_what_was_written_last() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let copies = PgCopiedValues::new(pool.clone());
    copies.write(&[]).await?;
    copies.write(&[copy("a", "1"), copy("b", "1")]).await?;
    let gone = CopiedKey {
        key: "b".to_string(),
        value: None,
    };
    copies
        .write(&[copy("a", "2"), gone, copy("c", "1")])
        .await?;

    let pairs = [("a", "2"), ("c", "1")].map(|(key, text)| (key.to_string(), text.to_string()));
    assert_eq!(texts(copies.read().await?), pairs);
    let one = copies.read_one("a").await?;
    assert_eq!(texts(one.into_iter().collect()), pairs[..1]);
    assert_eq!(copies.read_one("b").await?, None);

    // What has expired is not read, and is gone with the first write of the next server.
    sqlx::query(r#"UPDATE "ou_copied_values" SET "expires_at" = now() WHERE "key" = 'a'"#)
        .execute(&pool)
        .await?;
    assert_eq!(texts(copies.read().await?), pairs[1..]);
    assert_eq!(copies.read_one("a").await?, None);
    let copies = PgCopiedValues::new(pool.clone());
    copies.write(&[copy("d", "1")]).await?;
    let keys: Vec<String> =
        sqlx::query_scalar(r#"SELECT "key" FROM "ou_copied_values" ORDER BY "key""#)
            .fetch_all(&pool)
            .await?;
    assert_eq!(keys, ["c", "d"]);
    Ok(())
}

/// Some keys end with an id as a sender made it up. One that PostgreSQL cannot hold does not keep
/// the others from being copied.
#[tokio::test]
async fn a_key_that_cannot_be_held_does_not_stop_the_copy() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let copies = PgCopiedValues::new(pool);
    let long: String = [(); 200].map(|()| Uuid::new_v4().to_string()).concat();
    let gone = CopiedKey {
        key: "seen:\0".to_string(),
        value: None,
    };
    let changed = [copy("seen:\0", "1"), gone, copy(&long, "1"), copy("a", "1")];
    copies.write(&changed).await?;
    let copied = texts(copies.read().await?);
    assert_eq!(copied, [("a".to_string(), "1".to_string())]);
    Ok(())
}

/// What a server leaves as it stops is nobody's to read in the database, and goes to the next one
/// once: a server that is killed after that leaves nothing old behind.
#[tokio::test]
async fn what_a_server_leaves_is_taken_once() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let copies = PgCopiedValues::new(pool.clone());
    let seal = Seal::new("one", None);
    copies.write(&[copy("copied", "1")]).await?;
    copies.leave(0, vec![copy("a", "a code")], &seal).await?;
    copies.leave(7, vec![copy("earlier", "0")], &seal).await?;
    copies.forget_what_was_left().await?;

    let gone = CopiedKey {
        key: "gone".to_string(),
        value: None,
    };
    let soon_over = CopiedKey {
        key: "soon over".to_string(),
        value: Some(CopiedValue {
            text: "1".to_string(),
            left: Duration::from_secs(30),
        }),
    };
    let left = vec![copy("a", "a code"), gone.clone(), soon_over];
    copies.leave(0, left, &seal).await?;
    copies.leave(1, vec![copy("b", "2")], &seal).await?;
    copies.leave(2, vec![gone], &seal).await?;
    let stored: Vec<String> =
        sqlx::query_scalar(r#"SELECT "value" FROM "ou_copied_values" ORDER BY "key""#)
            .fetch_all(&pool)
            .await?;
    assert_eq!(stored.len(), 3, "a part for what is gone is none");
    assert!(!stored.iter().any(|value| value.contains("a code")));
    let copied = texts(copies.read().await?);
    assert_eq!(copied, [("copied".to_string(), "1".to_string())]);

    // A minute later, when one of them is over.
    sqlx::query(
        r#"UPDATE "ou_copied_values" SET "expires_at" = "expires_at" - interval '1 minute'"#,
    )
    .execute(&pool)
    .await?;
    let after_a_new_secret = Seal::new("two", Some("one".to_string()));
    let taken = copies.take_what_was_left(&after_a_new_secret).await?;
    let over: Vec<&str> = taken
        .iter()
        .filter(|key| key.value.as_ref().is_some_and(|value| value.left.is_zero()))
        .map(|key| key.key.as_str())
        .collect();
    assert_eq!(over, ["soon over"]);
    let pairs = [("a", "a code"), ("b", "2")];
    assert_eq!(
        texts(taken),
        pairs.map(|(key, text)| (key.to_string(), text.to_string()))
    );
    let again = copies.take_what_was_left(&after_a_new_secret).await?;
    assert!(again.is_empty(), "it is taken once");
    assert_eq!(copies.read().await?.len(), 1, "the copy stays");

    // What was closed with a secret nobody has any more is lost, and the rest is not.
    copies.leave(0, vec![copy("a", "1")], &seal).await?;
    let other = Seal::new("three", None);
    copies.leave(1, vec![copy("b", "2")], &other).await?;
    let taken = copies.take_what_was_left(&other).await?;
    assert_eq!(texts(taken), [("b".to_string(), "2".to_string())]);
    Ok(())
}

/// A server that is given a Valkey goes on there with the copy, and with what was left.
#[tokio::test]
async fn a_valkey_takes_the_copy_over() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let Some(cache) = each_server_cache().await?.pop() else {
        return Ok(());
    };
    let Some(valkey) = cache.as_valkey() else {
        return Ok(());
    };
    let copies = PgCopiedValues::new(pool.clone());
    let seal = Seal::new("one", None);
    let of_this_test = Uuid::new_v4();
    let key = |name: &str| format!("ou-db-pg-test:{of_this_test}:{name}");
    let text = |text: &str| format!(r#"{{"text":"{text}"}}"#);
    let copied = [copy(&key("copied"), &text("1"))];
    copies.write(&copied).await?;
    let left = vec![copy(&key("left"), &text("2"))];
    copies.leave(0, left, &seal).await?;
    assert_eq!(copies.hand_over_to(valkey, &seal).await?, 2);
    for (name, value) in [("copied", "1"), ("left", "2")] {
        let key = key(name);
        assert_eq!(valkey.get(&key).await?.as_deref(), Some(value), "{name}");
        valkey.delete(&key).await?;
    }
    assert!(copies.read().await?.is_empty());
    assert_eq!(copies.hand_over_to(valkey, &seal).await?, 0);
    Ok(())
}
