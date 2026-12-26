//! The copy in PostgreSQL of what a server without Valkey counts in its own memory
//! (`ou_db_pg::copied_values`, #17579).

use std::time::Duration;

use ou_cache::{CopiedKey, CopiedValue};
use ou_db_pg::copied_values::PgCopiedValues;
use ou_db_pg::testing::fresh_pool;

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

    // What has expired is not read, and is gone with the next write.
    sqlx::query(r#"UPDATE "ou_copied_values" SET "expires_at" = now() WHERE "key" = 'a'"#)
        .execute(&pool)
        .await?;
    assert_eq!(texts(copies.read().await?), pairs[1..]);
    assert_eq!(copies.read_one("a").await?, None);
    copies.write(&[copy("d", "1")]).await?;
    let keys: Vec<String> =
        sqlx::query_scalar(r#"SELECT "key" FROM "ou_copied_values" ORDER BY "key""#)
            .fetch_all(&pool)
            .await?;
    assert_eq!(keys, ["c", "d"]);
    Ok(())
}
