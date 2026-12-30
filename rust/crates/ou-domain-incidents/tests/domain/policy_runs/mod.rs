//! The on-call policy run jobs: what they keep in Valkey, in Node's keys and JSON, what each
//! job does to the runs it reads, against a database copied from Node's baseline, and each job
//! as the worker runs it.

mod in_flight;
mod jobs;
mod parity;
mod stuck;

use async_trait::async_trait;
use ou_cache::{CacheBackend, CacheError};
use parking_lot::Mutex;
use std::collections::BTreeMap;
use std::time::Duration;

/// A cache that keeps what it is given in memory, says for how long it was asked to keep each
/// value, and fails every read or write once told to, as a Valkey that is down does.
#[derive(Debug, Default)]
pub struct RecordingCache {
    kept: Mutex<BTreeMap<String, (String, Duration)>>,
    reads_fail: Mutex<bool>,
    writes_fail: Mutex<bool>,
}

impl RecordingCache {
    /// A cache holding `value` under `key`, kept for six hours.
    pub fn holding(key: &str, value: &str) -> Self {
        let cache = Self::default();
        cache.kept.lock().insert(
            key.to_string(),
            (value.to_string(), Duration::from_secs(6 * 60 * 60)),
        );
        cache
    }

    /// What it holds under `key`, and for how long it was asked to keep it.
    pub fn kept(&self, key: &str) -> Option<(String, Duration)> {
        self.kept.lock().get(key).cloned()
    }

    /// Every key it holds.
    pub fn keys(&self) -> Vec<String> {
        self.kept.lock().keys().cloned().collect()
    }

    /// From now on every read fails.
    pub fn fail_reads(&self) {
        *self.reads_fail.lock() = true;
    }

    /// From now on every write fails.
    pub fn fail_writes(&self) {
        *self.writes_fail.lock() = true;
    }

    fn down() -> CacheError {
        CacheError::Backend("the cache is down".into())
    }
}

#[async_trait]
impl CacheBackend for RecordingCache {
    async fn get(&self, key: &str) -> Result<Option<String>, CacheError> {
        if *self.reads_fail.lock() {
            return Err(Self::down());
        }
        Ok(self.kept.lock().get(key).map(|(value, _)| value.clone()))
    }

    async fn set(&self, key: &str, value: String, ttl: Duration) -> Result<(), CacheError> {
        if *self.writes_fail.lock() {
            return Err(Self::down());
        }
        self.kept.lock().insert(key.to_string(), (value, ttl));
        Ok(())
    }

    async fn delete(&self, key: &str) -> Result<(), CacheError> {
        if *self.writes_fail.lock() {
            return Err(Self::down());
        }
        self.kept.lock().remove(key);
        Ok(())
    }
}
