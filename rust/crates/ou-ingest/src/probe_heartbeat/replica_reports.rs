//! What each copy of a probe last said of itself: a hash of the server's cache for each probe,
//! with an entry for each copy, which Health, the probes' pages and the emails read.

use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use ou_cache::{CacheBackend, CacheError, CacheStructures};
use serde_json::Value;

use super::VALKEY_FAST_TIMEOUT;

/// The hashes of one kind of report. A check-in never waits long for them, nor fails with them.
#[derive(Clone)]
pub(super) struct ReplicaReports {
    pub(super) cache: Arc<dyn CacheBackend>,
    /// What the key of a probe's hash starts with.
    pub(super) key_prefix: &'static str,
    /// How long a report counts.
    pub(super) ttl_secs: i64,
    /// Of how many copies of a probe a report is kept.
    pub(super) max_replicas: usize,
}

impl ReplicaReports {
    /// The last report of `replica`, while it counts.
    pub(super) async fn of(
        &self,
        probe_id: &str,
        replica: &str,
        now: DateTime<Utc>,
    ) -> Option<Value> {
        let key = key_of(self.key_prefix, probe_id);
        let report = in_time(self.cache.hash_get(&key, replica)).await.ok()??;
        let report = serde_json::from_str(&report).ok()?;
        self.counts(&report, now).then_some(report)
    }

    /// The reports of the probe's copies that still count, the last heard first.
    #[cfg(test)]
    pub(super) async fn all(&self, probe_id: &str, now: DateTime<Utc>) -> Vec<Value> {
        let key = key_of(self.key_prefix, probe_id);
        let mut reports: Vec<Value> = in_time(self.cache.hash_entries(&key))
            .await
            .unwrap_or_default()
            .into_values()
            .filter_map(|report| serde_json::from_str(&report).ok())
            .filter(|report| self.counts(report, now))
            .collect();
        reports.sort_by_key(|report| std::cmp::Reverse(heard_at_ms(report)));
        reports
    }

    /// Keeps the `report` of `replica`, and says whether it could. Of more copies than are kept,
    /// those heard longest ago go.
    pub(super) async fn keep(
        &self,
        probe_id: &str,
        replica: &str,
        report: &Value,
        now: DateTime<Utc>,
    ) -> bool {
        let key = key_of(self.key_prefix, probe_id);
        let ttl = Duration::from_secs(self.ttl_secs.unsigned_abs());
        let report = report.to_string();
        let write = self
            .cache
            .hash_set_with_expiry_and_len(&key, replica, &report, ttl);
        let kept = async {
            if in_time(write).await? > self.max_replicas {
                let entries = in_time(self.cache.hash_entries(&key)).await?;
                let too_many = self.too_many(entries, replica, now);
                in_time(self.cache.hash_delete(&key, &too_many)).await?;
            }
            Ok::<(), CacheError>(())
        };
        match kept.await {
            Ok(()) => true,
            Err(error) => {
                tracing::debug!(%key, %error, "A probe's report of itself could not be kept");
                false
            }
        }
    }

    fn counts(&self, report: &Value, now: DateTime<Utc>) -> bool {
        heard_at_ms(report).is_some_and(|heard| {
            now.timestamp_millis().saturating_sub(heard) <= self.ttl_secs * 1000
        })
    }

    /// The copies in `entries` whose report does not count any more, and those heard longest ago
    /// that are more than are kept beside `replica`.
    fn too_many(
        &self,
        entries: HashMap<String, String>,
        replica: &str,
        now: DateTime<Utc>,
    ) -> Vec<String> {
        let mut heard: Vec<(Option<i64>, String)> = entries
            .into_iter()
            .filter(|(other, _)| other != replica)
            .map(|(other, report)| {
                let report = serde_json::from_str::<Value>(&report).ok();
                let report = report.filter(|report| self.counts(report, now));
                (report.as_ref().and_then(heard_at_ms), other)
            })
            .collect();
        heard.sort();
        let gone = heard.iter().filter(|(at, _)| at.is_none()).count();
        let over = (heard.len() + 1).saturating_sub(self.max_replicas);
        heard.truncate(gone.max(over));
        heard.into_iter().map(|(_, other)| other).collect()
    }
}

/// The key of the hash of `probe_id`'s copies.
pub(super) fn key_of(prefix: &str, probe_id: &str) -> String {
    format!("{prefix}{}", probe_id.trim().to_ascii_lowercase())
}

/// What `read` answers, unless it takes longer than a check-in waits.
async fn in_time<T>(read: impl Future<Output = Result<T, CacheError>>) -> Result<T, CacheError> {
    match tokio::time::timeout(VALKEY_FAST_TIMEOUT, read).await {
        Ok(answer) => answer,
        Err(_) => Err(CacheError::Away("no answer in time".to_string())),
    }
}

/// When the report was heard, on the server's clock.
fn heard_at_ms(report: &Value) -> Option<i64> {
    let at = report
        .get("receivedAt")
        .or_else(|| report.get("reportedAt"))?;
    let at = DateTime::parse_from_rfc3339(at.as_str()?).ok()?;
    Some(at.timestamp_millis())
}

#[cfg(test)]
mod tests {
    use std::error::Error;

    use chrono::TimeDelta;
    use serde_json::json;
    use uuid::Uuid;

    use super::*;

    /// The same in a Valkey and in the cache a server without one keeps itself (#17581).
    #[tokio::test]
    async fn of_too_many_copies_those_heard_last_are_kept() -> Result<(), Box<dyn Error>> {
        let now = Utc::now();
        let heard = |seconds: i64| {
            let at = now - TimeDelta::seconds(seconds);
            json!({ "receivedAt": at.to_rfc3339() })
        };
        for cache in ou_cache::testing::each_server_cache().await? {
            let probe = Uuid::new_v4().to_string();
            let reports = ReplicaReports {
                cache,
                key_prefix: "test-replica-reports:",
                ttl_secs: 300,
                max_replicas: 2,
            };
            for (replica, seconds) in [("gone", 7_200), ("old", 30), ("newer", 10), ("new", 0)] {
                assert!(reports.keep(&probe, replica, &heard(seconds), now).await);
            }
            assert_eq!(reports.all(&probe, now).await, [heard(0), heard(10)]);
            assert_eq!(reports.of(&probe, "new", now).await, Some(heard(0)));
            assert_eq!(reports.of(&probe, "old", now).await, None);
            let later = now + TimeDelta::seconds(295);
            assert_eq!(reports.all(&probe, later).await, [heard(0)]);
        }
        Ok(())
    }
}
