//! Rolling-window quantized aggregate cache (`SnappedWindowCache.ts`, 15s / 60s / 2m / 5m).

use chrono::{DateTime, TimeZone, Utc};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_ch::parse_datetime_value;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

/// Minimum aggregate cache TTL in seconds (`ANALYTICS_AGGREGATE_CACHE_TTL_SECONDS`).
pub const MIN_AGGREGATE_CACHE_TTL_SECS: u64 = 8;

/// Quantization bucket and TTL for rolling-window aggregate caching.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SnappedWindowBucket {
    /// Timestamp quantization grid in milliseconds (`15_000`, `60_000`, `120_000`, `300_000`).
    pub bucket_ms: i64,
    /// Recommended TTL in seconds (`15`, `30`, `45`, `60`).
    pub ttl_secs: u64,
}

impl SnappedWindowBucket {
    /// Computes the snapped bucket for `[start, end]` (`SnappedWindowCache.ts`):
    /// - `<= 1h`  -> 15s bucket, 15s TTL
    /// - `<= 24h` -> 60s bucket, 30s TTL
    /// - `< 7d`   -> 2m bucket,  45s TTL
    /// - `>= 7d`  -> 5m bucket,  60s TTL
    pub fn for_window(start: Option<DateTime<Utc>>, end: Option<DateTime<Utc>>) -> Self {
        let (Some(s), Some(e)) = (start, end) else {
            return Self {
                bucket_ms: 15_000,
                ttl_secs: 15,
            };
        };
        const ONE_HOUR_MS: i64 = 3_600_000;
        const TWENTY_FOUR_HOURS_MS: i64 = 24 * ONE_HOUR_MS;
        const SEVEN_DAYS_MS: i64 = 7 * TWENTY_FOUR_HOURS_MS;

        let duration = (e.timestamp_millis() - s.timestamp_millis()).abs();
        if duration <= ONE_HOUR_MS {
            Self {
                bucket_ms: 15_000,
                ttl_secs: 15,
            }
        } else if duration <= TWENTY_FOUR_HOURS_MS {
            Self {
                bucket_ms: 60_000,
                ttl_secs: 30,
            }
        } else if duration < SEVEN_DAYS_MS {
            Self {
                bucket_ms: 120_000,
                ttl_secs: 45,
            }
        } else {
            Self {
                bucket_ms: 300_000,
                ttl_secs: 60,
            }
        }
    }

    /// Effective TTL obeying `max(8s, bucket_ttl)`.
    pub fn effective_ttl(self) -> Duration {
        Duration::from_secs(self.ttl_secs.max(MIN_AGGREGATE_CACHE_TTL_SECS))
    }

    /// Quantizes `ts_ms` down to the nearest multiple of `self.bucket_ms`.
    pub fn snap_ms(self, ts_ms: i64) -> i64 {
        if self.bucket_ms <= 0 {
            return ts_ms;
        }
        ts_ms.div_euclid(self.bucket_ms) * self.bucket_ms
    }

    /// Quantizes a `DateTime<Utc>` and formats as ISO-8601 UTC.
    pub fn snap_datetime_iso(self, dt: DateTime<Utc>) -> String {
        let snapped_ms = self.snap_ms(dt.timestamp_millis());
        Utc.timestamp_millis_opt(snapped_ms)
            .single()
            .map(|d| d.to_rfc3339())
            .unwrap_or_else(|| dt.to_rfc3339())
    }
}

/// Window-snapped aggregate cache backed by `ou-cache::CacheBackend`.
#[derive(Clone)]
pub struct SnappedWindowCache {
    backend: Arc<dyn CacheBackend>,
}

impl std::fmt::Debug for SnappedWindowCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SnappedWindowCache").finish()
    }
}

impl Default for SnappedWindowCache {
    fn default() -> Self {
        Self::new(Arc::new(LocalCacheBackend::new(10_000)))
    }
}

impl SnappedWindowCache {
    /// Creates a `SnappedWindowCache` backed by any `ou-cache::CacheBackend`.
    pub fn new(backend: Arc<dyn CacheBackend>) -> Self {
        Self { backend }
    }

    /// Returns the underlying `ou-cache::CacheBackend` (Valkey in HA mode,
    /// `LocalCacheBackend` in single-node mode).
    pub fn backend(&self) -> &Arc<dyn CacheBackend> {
        &self.backend
    }

    /// Canonicalizes a JSON payload by sorting keys deterministically and snapping
    /// `DateTime` values (`{"_type": "DateTime", "value": ...}`) to `bucket`
    /// (`SnappedWindowCache.canonicalize`). As Node snaps only `Date` instances,
    /// a string is kept whole even when it reads as a time: it is a value the
    /// query compares, and two of them in one bucket ask different questions.
    pub fn canonicalize_value(value: &Value, bucket: SnappedWindowBucket) -> Value {
        match value {
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => value.clone(),
            Value::Object(map) if map.get("_type").and_then(Value::as_str) == Some("DateTime") => {
                match parse_datetime_value(value) {
                    Ok(dt) => Value::String(bucket.snap_datetime_iso(dt)),
                    // Not a time: kept as the object it is.
                    Err(_) => Self::canonicalize_object(map, bucket),
                }
            }
            Value::Object(map) => Self::canonicalize_object(map, bucket),
            Value::Array(items) => Value::Array(
                items
                    .iter()
                    .map(|el| Self::canonicalize_value(el, bucket))
                    .collect(),
            ),
        }
    }

    /// An object with its keys sorted and each value canonicalized.
    fn canonicalize_object(map: &Map<String, Value>, bucket: SnappedWindowBucket) -> Value {
        let sorted: BTreeMap<&String, &Value> = map.iter().collect();
        let mut out = Map::new();
        for (key, field) in sorted {
            out.insert(key.clone(), Self::canonicalize_value(field, bucket));
        }
        Value::Object(out)
    }

    /// Builds a hashed cache key `<namespace>:<tenant_id>:<sha256>`.
    pub fn build_key(
        namespace: &str,
        tenant_id: &str,
        payload: &Value,
        bucket: SnappedWindowBucket,
    ) -> String {
        let canonical = Self::canonicalize_value(payload, bucket);
        let serialized = canonical.to_string();
        let hash = hex::encode(Sha256::digest(serialized.as_bytes()));
        format!("{namespace}:{tenant_id}:{hash}")
    }

    /// Reads a cached JSON object, gracefully ignoring backend errors.
    pub async fn get_json(&self, key: &str) -> Option<Value> {
        let raw = self.backend.get(key).await.ok()??;
        serde_json::from_str(&raw).ok()
    }

    /// Stores a JSON object with `bucket.effective_ttl()`, gracefully ignoring backend errors.
    pub async fn set_json(&self, key: &str, value: &Value, bucket: SnappedWindowBucket) {
        let _ = self
            .backend
            .set(key, value.to_string(), bucket.effective_ttl())
            .await;
    }
}
