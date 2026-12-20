//! `CacheReauthenticationStore`: what Confirm it's you keeps, in this
//! process's cache and in Valkey, where Node's release reads and writes the
//! same keys (`Utils/Reauthentication/Reauthentication.ts`).

use async_trait::async_trait;
use fred::prelude::{Builder, ClientLike, Config, Expiration, KeysInterface, LuaInterface};
use ou_cache::{
    AtomicCacheBackend, CacheBackend, CacheError, LocalCacheBackend, ValkeyCacheBackend,
};
use ou_domain_core::{CacheReauthenticationStore, DomainError, ReauthenticationStore};
use std::sync::Arc;
use std::time::Duration;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const TEN_MINUTES: Duration = Duration::from_secs(600);
const THIRTY_DAYS: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// Node's script for one more attempt (`COUNT_ATTEMPT_SCRIPT`).
const COUNT_ATTEMPT_SCRIPT: &str = "local count = redis.call('INCR', KEYS[1]); if count == 1 then redis.call('EXPIRE', KEYS[1], ARGV[1]); end; return count";

fn local() -> CacheReauthenticationStore {
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    CacheReauthenticationStore::new(cache)
}

#[tokio::test]
async fn a_confirmation_and_a_count_are_kept_and_forgotten() -> TestResult {
    let store = local();
    assert_eq!(format!("{store:?}"), "CacheReauthenticationStore { .. }");
    let key = "reauthentication:confirmed:5e551010-0000-4000-8000-000000000001";
    assert_eq!(store.get(key).await?, None);
    store
        .set(key, "{\"userId\":\"u\"}".to_string(), TEN_MINUTES)
        .await?;
    assert_eq!(store.get(key).await?.as_deref(), Some("{\"userId\":\"u\"}"));
    store.delete(key).await?;
    assert_eq!(store.get(key).await?, None);

    let attempts = "reauthentication:attempts:5e551010-0000-4000-8000-000000000001";
    for expected in 1..=3 {
        assert_eq!(store.increment(attempts, THIRTY_DAYS).await?, expected);
    }
    assert_eq!(store.get(attempts).await?.as_deref(), Some("3"));
    store.delete(attempts).await?;
    assert_eq!(store.increment(attempts, THIRTY_DAYS).await?, 1);

    // Valkey's INCR refuses a value that is no count, and so does this.
    store.set(attempts, "five".to_string(), TEN_MINUTES).await?;
    let Err(refused) = store.increment(attempts, THIRTY_DAYS).await else {
        return Err("a value that is no count was counted".into());
    };
    assert_eq!(
        refused.to_string(),
        "ERR value is not an integer or out of range"
    );
    Ok(())
}

/// Attempts made at once are each counted.
#[tokio::test]
async fn attempts_made_at_once_are_each_counted() -> TestResult {
    let store = Arc::new(local());
    let key = "reauthentication:attempts:5e551010-0000-4000-8000-000000000002";
    let mut counting = Vec::new();
    for _ in 0..8 {
        let store = Arc::clone(&store);
        counting.push(tokio::spawn(async move {
            store.increment(key, THIRTY_DAYS).await
        }));
    }
    let mut counts = Vec::new();
    for count in counting {
        counts.push(tokio::time::timeout(Duration::from_secs(10), count).await???);
    }
    counts.sort_unstable();
    assert_eq!(counts, (1..=8).collect::<Vec<u64>>());
    Ok(())
}

/// A cache that fails every operation as told.
#[derive(Default)]
struct Failing;

#[async_trait]
impl CacheBackend for Failing {
    async fn get(&self, _: &str) -> Result<Option<String>, CacheError> {
        Err(CacheError::Backend("connection refused".to_string()))
    }

    async fn set(&self, _: &str, _: String, _: Duration) -> Result<(), CacheError> {
        Err(CacheError::Backend("connection refused".to_string()))
    }

    async fn delete(&self, _: &str) -> Result<(), CacheError> {
        Err(CacheError::Backend("connection refused".to_string()))
    }
}

#[async_trait]
impl AtomicCacheBackend for Failing {
    async fn set_if_absent(&self, _: &str, _: String, _: Duration) -> Result<bool, CacheError> {
        Err(CacheError::Backend("connection refused".to_string()))
    }

    async fn take(&self, _: &str) -> Result<Option<String>, CacheError> {
        Err(CacheError::Backend("connection refused".to_string()))
    }

    async fn delete_if_value(&self, _: &str, _: &str) -> Result<bool, CacheError> {
        Err(CacheError::Backend("connection refused".to_string()))
    }

    async fn increment_by_with_expiry(
        &self,
        _: &str,
        _: u64,
        _: Duration,
    ) -> Result<u64, CacheError> {
        Err(CacheError::Backend("connection refused".to_string()))
    }
}

#[tokio::test]
async fn a_cache_that_cannot_be_reached_is_said_so() -> TestResult {
    let failing = Arc::new(Failing);
    let store = CacheReauthenticationStore::new(failing);
    let unreachable = "cache backend error: connection refused";
    let errors: [DomainError; 4] = [
        store.get("k").await.err().ok_or("read")?,
        store
            .set("k", "v".to_string(), TEN_MINUTES)
            .await
            .err()
            .ok_or("kept")?,
        store.delete("k").await.err().ok_or("forgot")?,
        store
            .increment("k", TEN_MINUTES)
            .await
            .err()
            .ok_or("counted")?,
    ];
    for error in errors {
        assert!(
            matches!(&error, DomainError::ServiceUnavailable(m) if m == unreachable),
            "{error:?}"
        );
    }
    Ok(())
}

/// Subsequent increments never extend the fixed window set on the first increment (#14039).
#[tokio::test]
async fn subsequent_increments_never_extend_the_window() -> TestResult {
    let store = local();
    let key = "reauthentication:attempts:5e551010-0000-4000-8000-000000000003";
    assert_eq!(store.increment(key, Duration::from_millis(120)).await?, 1);
    tokio::time::sleep(Duration::from_millis(60)).await;
    // Even passing a much longer TTL must keep the original 120ms deadline.
    assert_eq!(store.increment(key, Duration::from_secs(60)).await?, 2);
    tokio::time::sleep(Duration::from_millis(90)).await;
    // Window has expired: the counter resets to 1.
    assert_eq!(store.increment(key, Duration::from_secs(60)).await?, 1);
    Ok(())
}

/// The keys Node's release writes are read here, and these are read by it:
/// a confirmation kept with `SET ... EX`, and a count Node's script made and
/// this one goes on with, and the other way round.
#[tokio::test]
async fn node_and_rust_share_what_valkey_keeps() -> TestResult {
    let url = ou_testkit::or_skip!(ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)?);
    let backend = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let store = CacheReauthenticationStore::new(backend);
    let node = Builder::from_config(Config::from_url(&url)?).build()?;
    node.init().await?;
    let session = uuid::Uuid::new_v4();
    let confirmed = format!("reauthentication:confirmed:{session}");
    let attempts = format!("reauthentication:attempts:{session}");

    let kept = format!("{{\"userId\":\"{session}\",\"confirmedAt\":1767225600000}}");
    let _: () = node
        .set(
            &confirmed,
            kept.as_str(),
            Some(Expiration::EX(600)),
            None,
            false,
        )
        .await?;
    assert_eq!(store.get(&confirmed).await?.as_deref(), Some(kept.as_str()));
    store
        .set(&confirmed, "rust".to_string(), TEN_MINUTES)
        .await?;
    let read: Option<String> = node.get(&confirmed).await?;
    assert_eq!(read.as_deref(), Some("rust"));
    let ttl: i64 = node.ttl(&confirmed).await?;
    assert!((590..=600).contains(&ttl), "{ttl}");

    let counted: i64 = node
        .eval(COUNT_ATTEMPT_SCRIPT, vec![attempts.clone()], vec!["120"])
        .await?;
    assert_eq!(counted, 1);
    // Subsequent Rust increment with THIRTY_DAYS must NOT extend the 120s window (#14039).
    assert_eq!(store.increment(&attempts, THIRTY_DAYS).await?, 2);
    let ttl_after_rust: i64 = node.ttl(&attempts).await?;
    assert!(
        (1..=120).contains(&ttl_after_rust),
        "expected fixed window <=120s, got {ttl_after_rust}"
    );
    let counted: i64 = node
        .eval(
            COUNT_ATTEMPT_SCRIPT,
            vec![attempts.clone()],
            vec!["2592000"],
        )
        .await?;
    assert_eq!(counted, 3);
    let ttl: i64 = node.ttl(&attempts).await?;
    assert!((1..=120).contains(&ttl), "{ttl}");

    store.delete(&confirmed).await?;
    store.delete(&attempts).await?;
    let gone: i64 = node.exists(vec![confirmed, attempts]).await?;
    assert_eq!(gone, 0);
    node.quit().await?;
    Ok(())
}
