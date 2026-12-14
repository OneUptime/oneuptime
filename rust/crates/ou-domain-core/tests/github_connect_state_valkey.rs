//! `PgCoreStore` GitHub connect state storage: shared across replicas in Valkey
//! (`with_atomic_cache`) with TTL and single-use consumption, plain `CacheBackend`
//! (`with_cache`), and in-process fallback when no cache is configured.

use chrono::Utc;
use ou_cache::{LocalCacheBackend, ValkeyCacheBackend};
use ou_domain_core::state::{GitHubConnectStateRecord, SettingsStore};
use ou_domain_core::PgCoreStore;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn lazy_pool() -> sqlx::PgPool {
    PgPoolOptions::new().connect_lazy_with(PgConnectOptions::new())
}

#[tokio::test]
async fn github_connect_state_in_memory_fallback_and_plain_cache_are_single_use() -> TestResult {
    let record = GitHubConnectStateRecord {
        project_id: Uuid::new_v4().to_string(),
        user_id: Uuid::new_v4().to_string(),
        expires_at_ms: Utc::now().timestamp_millis() + 60_000,
    };

    // Fallback (no cache wired)
    let fallback = PgCoreStore::new(lazy_pool());
    let h1 = format!("fallback-{}", Uuid::new_v4());
    fallback
        .save_github_connect_state(&h1, record.clone())
        .await?;
    assert_eq!(
        fallback.take_github_connect_state(&h1).await?,
        Some(record.clone())
    );
    assert_eq!(fallback.take_github_connect_state(&h1).await?, None);

    // Plain CacheBackend (with_cache)
    let local = Arc::new(LocalCacheBackend::new(64));
    let cached = PgCoreStore::new(lazy_pool()).with_cache(local);
    let h2 = format!("plain-cache-{}", Uuid::new_v4());
    cached
        .save_github_connect_state(&h2, record.clone())
        .await?;
    assert_eq!(
        cached.take_github_connect_state(&h2).await?,
        Some(record.clone())
    );
    assert_eq!(cached.take_github_connect_state(&h2).await?, None);

    // Atomic cache (LocalCacheBackend implements AtomicCacheBackend too)
    let atomic_local = Arc::new(LocalCacheBackend::new(64));
    let atomic = PgCoreStore::new(lazy_pool()).with_atomic_cache(atomic_local);
    let h3 = format!("atomic-local-{}", Uuid::new_v4());
    atomic
        .save_github_connect_state(&h3, record.clone())
        .await?;
    assert_eq!(atomic.take_github_connect_state(&h3).await?, Some(record));
    assert_eq!(atomic.take_github_connect_state(&h3).await?, None);
    Ok(())
}

#[tokio::test]
async fn github_connect_state_is_shared_and_consumed_atomically_on_valkey() -> TestResult {
    let Some(valkey_url) = ou_testkit::service_url("OU_TEST_VALKEY_URL")? else {
        return Ok(());
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&valkey_url).await?);
    let replica_a = PgCoreStore::new(lazy_pool()).with_atomic_cache(Arc::clone(&valkey));
    let replica_b = PgCoreStore::new(lazy_pool()).with_atomic_cache(valkey);

    let hash = format!("w2b-github-state-{}", Uuid::new_v4());
    let record = GitHubConnectStateRecord {
        project_id: Uuid::new_v4().to_string(),
        user_id: Uuid::new_v4().to_string(),
        expires_at_ms: Utc::now().timestamp_millis() + 60_000,
    };

    replica_a
        .save_github_connect_state(&hash, record.clone())
        .await?;
    // Second replica takes it atomically; a subsequent take finds nothing.
    assert_eq!(
        replica_b.take_github_connect_state(&hash).await?,
        Some(record)
    );
    assert_eq!(replica_a.take_github_connect_state(&hash).await?, None);
    Ok(())
}
