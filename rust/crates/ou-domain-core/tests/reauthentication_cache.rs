//! `CacheReauthenticationStore`: what Confirm it's you keeps, in this
//! process's cache and in Valkey, where Node's release reads and writes the
//! same keys (`Utils/Reauthentication/Reauthentication.ts`).

use async_trait::async_trait;
use fred::prelude::{Builder, ClientLike, Config, Expiration, KeysInterface, LuaInterface};
use ou_cache::{
    CacheBackend, CacheError, DistributedLock, LocalCacheBackend, LockLease, ValkeyCacheBackend,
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
    CacheReauthenticationStore::new(cache.clone(), cache)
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

/// A cache and a lock that fail as told.
#[derive(Default)]
struct Failing {
    never_locks: bool,
    release_fails: bool,
}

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
impl DistributedLock for Failing {
    async fn acquire(&self, key: &str, _: Duration) -> Result<Option<LockLease>, CacheError> {
        if self.never_locks {
            return Ok(None);
        }
        Ok(Some(LockLease {
            key: key.to_string(),
            token: "token".to_string(),
        }))
    }

    async fn release(&self, _: &LockLease) -> Result<bool, CacheError> {
        if self.release_fails {
            return Err(CacheError::Backend("connection reset".to_string()));
        }
        Ok(true)
    }
}

#[tokio::test]
async fn a_cache_that_cannot_be_reached_is_said_so() -> TestResult {
    let failing = Arc::new(Failing::default());
    let store = CacheReauthenticationStore::new(failing.clone(), failing);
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

    let locked_out = Arc::new(Failing {
        never_locks: true,
        ..Failing::default()
    });
    let store = CacheReauthenticationStore::new(Arc::new(LocalCacheBackend::new(10)), locked_out);
    let Err(error) = store.increment("k", TEN_MINUTES).await else {
        return Err("a count was made without the lock".into());
    };
    assert_eq!(error.to_string(), "The attempt could not be counted.");

    let cache = Arc::new(LocalCacheBackend::new(10));
    let sticky = Arc::new(Failing {
        release_fails: true,
        ..Failing::default()
    });
    let store = CacheReauthenticationStore::new(cache, sticky);
    assert_eq!(store.increment("k", TEN_MINUTES).await?, 1);
    Ok(())
}

/// The keys Node's release writes are read here, and these are read by it:
/// a confirmation kept with `SET ... EX`, and a count Node's script made and
/// this one goes on with, and the other way round.
#[tokio::test]
async fn node_and_rust_share_what_valkey_keeps() -> TestResult {
    let url = ou_testkit::or_skip!(ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)?);
    let backend = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let store = CacheReauthenticationStore::new(backend.clone(), backend);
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
        .eval(
            COUNT_ATTEMPT_SCRIPT,
            vec![attempts.clone()],
            vec!["2592000"],
        )
        .await?;
    assert_eq!(counted, 1);
    assert_eq!(store.increment(&attempts, THIRTY_DAYS).await?, 2);
    let counted: i64 = node
        .eval(
            COUNT_ATTEMPT_SCRIPT,
            vec![attempts.clone()],
            vec!["2592000"],
        )
        .await?;
    assert_eq!(counted, 3);
    let ttl: i64 = node.ttl(&attempts).await?;
    assert!(ttl > 2_591_000, "{ttl}");

    store.delete(&confirmed).await?;
    store.delete(&attempts).await?;
    let gone: i64 = node.exists(vec![confirmed, attempts]).await?;
    assert_eq!(gone, 0);
    node.quit().await?;
    Ok(())
}
