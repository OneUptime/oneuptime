//! The generations a job starts in the shared cache (`CacheGenerations.bump`).

use crate::fixtures::{deps, TestResult};
use async_trait::async_trait;
use ou_cache::{CacheBackend, CacheError, LocalCacheBackend, PubSubBackend};
use ou_workers::executors::support::{bump_cache_generations, CACHE_GENERATIONS_CHANNEL};
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc::Receiver;

const TTL: Duration = Duration::from_secs(60);

/// A cache that is down: it takes nothing and announces nothing.
#[derive(Debug)]
struct Down;

fn down() -> CacheError {
    CacheError::Backend("the cache is down".to_string())
}

#[async_trait]
impl CacheBackend for Down {
    async fn get(&self, _key: &str) -> Result<Option<String>, CacheError> {
        Err(down())
    }

    async fn set(&self, _key: &str, _value: String, _ttl: Duration) -> Result<(), CacheError> {
        Err(down())
    }

    async fn delete(&self, _key: &str) -> Result<(), CacheError> {
        Err(down())
    }
}

#[async_trait]
impl PubSubBackend for Down {
    async fn publish(&self, _channel: &str, _payload: String) -> Result<(), CacheError> {
        Err(down())
    }

    async fn subscribe(&self, _channel: &str) -> Result<Receiver<String>, CacheError> {
        Err(down())
    }
}

fn lazy_pool() -> Result<PgPool, sqlx::Error> {
    PgPoolOptions::new().connect_lazy("postgres://localhost/unused")
}

fn keys(names: &[&str]) -> Vec<String> {
    names.iter().map(ToString::to_string).collect()
}

/// The next announcement within a bound, if any.
async fn announced(rx: &mut Receiver<String>) -> Result<Option<Value>, serde_json::Error> {
    match tokio::time::timeout(Duration::from_millis(500), rx.recv()).await {
        Ok(Some(message)) => serde_json::from_str(&message).map(Some),
        _ => Ok(None),
    }
}

/// Each key once: a new token kept under Node's key, then announced.
#[tokio::test]
async fn a_generation_is_kept_and_announced_once_per_key() -> TestResult {
    ou_testkit::trace_everything();
    let (deps, cache) = deps(&lazy_pool()?, Vec::new());
    let mut rx = cache.subscribe(CACHE_GENERATIONS_CHANNEL).await?;
    bump_cache_generations(&deps, "things", "the things", &keys(&["a", "a", "b"]), TTL).await;

    for key in ["a", "b"] {
        let token = cache
            .get(&format!("things-{key}"))
            .await?
            .ok_or("the token was kept")?;
        assert_eq!(
            announced(&mut rx).await?,
            Some(json!(["things", key, token]))
        );
    }
    assert_eq!(announced(&mut rx).await?, None);
    Ok(())
}

/// A token the cache does not take is not announced; the bump does not fail.
#[tokio::test]
async fn a_generation_the_cache_refuses_is_not_announced() -> TestResult {
    ou_testkit::trace_everything();
    let (deps, cache) = deps(&lazy_pool()?, Vec::new());
    let deps = ExecutorDeps::new(deps.pool.clone(), Arc::clone(&deps.service), Arc::new(Down))
        .with_pubsub(cache.clone());
    let mut rx = cache.subscribe(CACHE_GENERATIONS_CHANNEL).await?;
    bump_cache_generations(&deps, "things", "the things", &keys(&["a"]), TTL).await;
    assert_eq!(announced(&mut rx).await?, None);
    Ok(())
}

/// An announcement that fails, or no publisher at all, still keeps the token.
#[tokio::test]
async fn a_generation_is_kept_when_it_cannot_be_announced() -> TestResult {
    ou_testkit::trace_everything();
    let (deps, _cache) = deps(&lazy_pool()?, Vec::new());
    let cache = Arc::new(LocalCacheBackend::new(100));
    let unannounced =
        ExecutorDeps::new(deps.pool.clone(), Arc::clone(&deps.service), cache.clone());
    let failing = unannounced.clone().with_pubsub(Arc::new(Down));

    bump_cache_generations(&unannounced, "things", "the things", &keys(&["a"]), TTL).await;
    bump_cache_generations(&failing, "things", "the things", &keys(&["b"]), TTL).await;
    assert!(cache.get("things-a").await?.is_some());
    assert!(cache.get("things-b").await?.is_some());
    Ok(())
}
