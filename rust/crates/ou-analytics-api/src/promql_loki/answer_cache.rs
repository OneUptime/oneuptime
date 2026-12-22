//! Window-snapped answer cache for Prometheus- and Loki-compatible query APIs
//! (port of Node's `CompatibleQueryAnswerCache.ts`, `#12266`).

use crate::scope::{SnappedWindowBucket, SnappedWindowCache, TelemetryServiceFilter};
use chrono::{TimeZone, Utc};
use serde_json::{json, Value};

/// Which compatible query API owns a cached answer slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CompatibleAnswerApi {
    Prometheus,
    Loki,
}

impl CompatibleAnswerApi {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Prometheus => "prometheus",
            Self::Loki => "loki",
        }
    }
}

/// Which compatible query route owns a cached answer slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CompatibleAnswerRoute {
    Query,
    QueryRange,
}

impl CompatibleAnswerRoute {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Query => "query",
            Self::QueryRange => "query_range",
        }
    }
}

/// Cache slot parameters identifying a compatible query answer.
#[derive(Debug, Clone)]
pub(super) struct CompatibleAnswerSlot {
    pub(super) cache_key: String,
    pub(super) bucket: SnappedWindowBucket,
    #[cfg(test)]
    pub(super) is_snapped: bool,
}

/// Input describing what a compatible query answer depends on.
pub(super) struct CompatibleAnswerKey<'a> {
    pub(super) api: CompatibleAnswerApi,
    pub(super) route: CompatibleAnswerRoute,
    pub(super) project_id: &'a str,
    pub(super) service_filter: &'a TelemetryServiceFilter,
    pub(super) start_ms: i64,
    pub(super) end_ms: i64,
    pub(super) now_ms: i64,
    pub(super) exact_window: Option<Value>,
    pub(super) parameters: Value,
}

fn sorted_ids(ids: Option<&Vec<String>>) -> Value {
    match ids {
        None => Value::Null,
        Some(list) => {
            let mut copy = list.clone();
            copy.sort();
            json!(copy)
        }
    }
}

/// Computes the snapped-or-exact cache slot matching Node's `CompatibleQueryAnswerCache.getSlot`.
pub(super) fn compatible_answer_slot(req: &CompatibleAnswerKey<'_>) -> CompatibleAnswerSlot {
    let start_dt = Utc.timestamp_millis_opt(req.start_ms).single();
    let end_dt = Utc.timestamp_millis_opt(req.end_ms).single();
    let bucket = SnappedWindowBucket::for_window(start_dt, end_dt);
    let is_snapped = (req.end_ms - req.now_ms).abs() <= bucket.bucket_ms;

    let window = if is_snapped {
        json!({
            "snappedTo": bucket.bucket_ms,
            "startMs": bucket.snap_ms(req.start_ms),
            "endMs": bucket.snap_ms(req.end_ms),
        })
    } else {
        json!({
            "exactly": req.exact_window.clone().unwrap_or_else(|| json!({
                "startMs": req.start_ms,
                "endMs": req.end_ms,
            })),
        })
    };

    let payload = json!({
        "serviceIds": sorted_ids(req.service_filter.service_ids.as_ref()),
        "excludedServiceIds": sorted_ids(req.service_filter.excluded_service_ids.as_ref()),
        "window": window,
        "parameters": req.parameters,
    });
    let namespace = format!(
        "compatible-query-{}-{}",
        req.api.as_str(),
        req.route.as_str()
    );
    let cache_key = SnappedWindowCache::build_key(&namespace, req.project_id, &payload, bucket);
    CompatibleAnswerSlot {
        cache_key,
        bucket,
        #[cfg(test)]
        is_snapped,
    }
}

/// Reads a cached JSON answer envelope (`{"answer": "<json>"}`) if present.
pub(super) async fn get_cached_answer(
    cache: &SnappedWindowCache,
    slot: &CompatibleAnswerSlot,
) -> Option<Value> {
    let kept = cache.get_json(&slot.cache_key).await?;
    let raw = kept.get("answer")?.as_str()?;
    serde_json::from_str::<Value>(raw).ok()
}

/// Stores a successful JSON answer envelope as serialized JSON text so label keys
/// such as `_type` are preserved verbatim across Redis/Valkey round-trips.
pub(super) async fn set_cached_answer(
    cache: &SnappedWindowCache,
    slot: &CompatibleAnswerSlot,
    answer: &Value,
) {
    let Ok(serialized) = serde_json::to_string(answer) else {
        return;
    };
    let envelope = json!({ "answer": serialized });
    cache
        .set_json(&slot.cache_key, &envelope, slot.bucket)
        .await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn compatible_answer_cache_snaps_live_windows_isolates_scopes_and_preserves_labels(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let cache = SnappedWindowCache::default();
        let now_ms = 1_700_000_005_000_i64;
        let filter_a = TelemetryServiceFilter {
            service_ids: Some(vec!["svc-b".into(), "svc-a".into()]),
            excluded_service_ids: None,
        };
        let filter_a_reordered = TelemetryServiceFilter {
            service_ids: Some(vec!["svc-a".into(), "svc-b".into()]),
            excluded_service_ids: None,
        };
        let filter_other = TelemetryServiceFilter {
            service_ids: Some(vec!["svc-c".into()]),
            excluded_service_ids: None,
        };

        let slot1 = compatible_answer_slot(&CompatibleAnswerKey {
            api: CompatibleAnswerApi::Prometheus,
            route: CompatibleAnswerRoute::QueryRange,
            project_id: "proj-1",
            service_filter: &filter_a,
            start_ms: now_ms - 600_000,
            end_ms: now_ms,
            now_ms,
            exact_window: None,
            parameters: json!({ "query": "up", "stepMs": 60_000 }),
        });
        let slot2 = compatible_answer_slot(&CompatibleAnswerKey {
            api: CompatibleAnswerApi::Prometheus,
            route: CompatibleAnswerRoute::QueryRange,
            project_id: "proj-1",
            service_filter: &filter_a_reordered,
            start_ms: now_ms - 600_000 + 2_000,
            end_ms: now_ms + 2_000,
            now_ms: now_ms + 2_000,
            exact_window: None,
            parameters: json!({ "query": "up", "stepMs": 60_000 }),
        });
        assert!(slot1.is_snapped && slot2.is_snapped);
        assert_eq!(slot1.cache_key, slot2.cache_key);

        let slot_other = compatible_answer_slot(&CompatibleAnswerKey {
            api: CompatibleAnswerApi::Prometheus,
            route: CompatibleAnswerRoute::QueryRange,
            project_id: "proj-1",
            service_filter: &filter_other,
            start_ms: now_ms - 600_000,
            end_ms: now_ms,
            now_ms,
            exact_window: None,
            parameters: json!({ "query": "up", "stepMs": 60_000 }),
        });
        assert_ne!(slot1.cache_key, slot_other.cache_key);

        // Historical windows stay exact and are not snapped.
        let hist_slot = compatible_answer_slot(&CompatibleAnswerKey {
            api: CompatibleAnswerApi::Prometheus,
            route: CompatibleAnswerRoute::Query,
            project_id: "proj-1",
            service_filter: &filter_a,
            start_ms: 1_600_000_001_000,
            end_ms: 1_600_000_001_000,
            now_ms,
            exact_window: None,
            parameters: json!({ "query": "up" }),
        });
        assert!(!hist_slot.is_snapped);

        let payload = json!({
            "status": "success",
            "data": {
                "resultType": "vector",
                "result": [{ "metric": { "_type": "DateTime", "value": "raw" }, "value": [1700000000.0, "1"] }]
            }
        });
        set_cached_answer(&cache, &slot1, &payload).await;
        let hit = get_cached_answer(&cache, &slot2)
            .await
            .ok_or("expected snapped cache hit")?;
        assert_eq!(hit, payload);
        assert!(get_cached_answer(&cache, &slot_other).await.is_none());
        Ok(())
    }
}
