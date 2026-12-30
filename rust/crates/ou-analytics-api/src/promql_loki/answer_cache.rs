//! The answers of `query` and `query_range` of both APIs, kept for a few seconds
//! (port of Node's `CompatibleQueryAnswerCache.ts`, `#12266`): those who have the same dashboard
//! open share them.

use std::future::Future;

use axum::body::Bytes;
use chrono::{DateTime, TimeZone, Utc};
use serde_json::{json, Value};

use super::PromEvalError;
use crate::compatible_query_limit::{CompatibleQueryApi, CompatibleQueryRefusal, Counted};
use crate::scope::{SnappedWindowBucket, SnappedWindowCache, TelemetryServiceFilter};
use crate::shared_reads::SharedReads;
use crate::AnalyticsApiState;

/// Which compatible query route owns a cached answer slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CompatibleAnswerRoute {
    Query,
    QueryRange,
    /// Why a query answered nothing.
    WhyEmpty,
}

impl CompatibleAnswerRoute {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Query => "query",
            Self::QueryRange => "query_range",
            Self::WhyEmpty => "why_empty",
        }
    }

    /// How long an answer for the time from `start` to `end` is kept, and shared by whom. Why
    /// there is no data is kept a minute at least: a dashboard that is broken asks again and
    /// again, and is no less broken the next moment.
    fn bucket(
        self,
        start: Option<DateTime<Utc>>,
        end: Option<DateTime<Utc>>,
    ) -> SnappedWindowBucket {
        let bucket = SnappedWindowBucket::for_window(start, end);
        match self {
            Self::Query | Self::QueryRange => bucket,
            Self::WhyEmpty => SnappedWindowBucket {
                bucket_ms: bucket.bucket_ms.max(60_000),
                ttl_secs: bucket.ttl_secs.max(60),
            },
        }
    }
}

/// Cache slot parameters identifying a compatible query answer.
#[derive(Debug, Clone)]
struct CompatibleAnswerSlot {
    cache_key: String,
    bucket: SnappedWindowBucket,
    #[cfg(test)]
    is_snapped: bool,
}

/// Input describing what a compatible query answer depends on.
pub(super) struct CompatibleAnswerKey<'a> {
    pub(super) api: CompatibleQueryApi,
    pub(super) route: CompatibleAnswerRoute,
    pub(super) project_id: &'a str,
    pub(super) service_filter: &'a TelemetryServiceFilter,
    pub(super) start_ms: i64,
    pub(super) end_ms: i64,
    pub(super) now_ms: i64,
    pub(super) exact_window: Option<Value>,
    pub(super) parameters: Value,
}

/// Computes the snapped-or-exact cache slot matching Node's `CompatibleQueryAnswerCache.getSlot`.
fn compatible_answer_slot(req: &CompatibleAnswerKey<'_>) -> CompatibleAnswerSlot {
    let start_dt = Utc.timestamp_millis_opt(req.start_ms).single();
    let end_dt = Utc.timestamp_millis_opt(req.end_ms).single();
    let bucket = req.route.bucket(start_dt, end_dt);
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
        "scope": req.service_filter.cache_key(),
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

/// The longest answer that is kept. One that is longer is worked out again: a few of them would
/// take all the room there is.
const MAX_KEPT_BYTES: usize = 16 * 1024 * 1024;

/// Why a query has no answer.
#[derive(Debug, Clone)]
pub(crate) enum Unanswered {
    /// The project has had its queries of this minute.
    TooMany(CompatibleQueryRefusal),
    Failed(PromEvalError),
}

impl From<CompatibleQueryRefusal> for Unanswered {
    fn from(refusal: CompatibleQueryRefusal) -> Self {
        Self::TooMany(refusal)
    }
}

impl From<PromEvalError> for Unanswered {
    fn from(error: PromEvalError) -> Self {
        Self::Failed(error)
    }
}

/// The queries being answered, each by the slot its answer is kept in.
pub(crate) type SharedAnswers = SharedReads<Result<Bytes, Unanswered>>;

/// Counts a request of a project, or a query that is worked out for it.
pub(super) async fn count_for_project(
    state: &AnalyticsApiState,
    counted: Counted,
    project_id: &str,
) -> Result<(), CompatibleQueryRefusal> {
    match state.compatible_query_limit() {
        Some(limit) => limit.count(counted, project_id).await,
        None => Ok(()),
    }
}

/// The answer to a query: the one kept in its slot, else what `work` finds, which is then kept.
/// Those who ask the same at one time share it. Only one that is worked out counts as a query.
pub(super) async fn kept_answer<F>(
    state: &AnalyticsApiState,
    asked: &CompatibleAnswerKey<'_>,
    work: impl FnOnce() -> F,
) -> Result<Bytes, Unanswered>
where
    F: Future<Output = Result<String, PromEvalError>>,
{
    let slot = compatible_answer_slot(asked);
    let shared = &state.shared_answers;
    shared
        .read(&slot.cache_key, || async {
            if let Some(kept) = get_cached_answer(&state.cache, &slot).await {
                return Ok(Bytes::from(kept));
            }
            count_for_project(state, Counted::Query(asked.api), asked.project_id).await?;
            let answer = work().await?;
            set_cached_answer(&state.cache, &slot, &answer).await;
            Ok(Bytes::from(answer))
        })
        .await
}

/// The answer kept in a slot (`{"answer": "<json>"}`), as the JSON text it was answered in.
async fn get_cached_answer(
    cache: &SnappedWindowCache,
    slot: &CompatibleAnswerSlot,
) -> Option<String> {
    let kept = cache.get_json(&slot.cache_key).await?;
    Some(kept.get("answer")?.as_str()?.to_string())
}

/// Keeps an answer that is JSON. It is kept as text, so that label keys such as `_type` are the
/// same when it is read again.
async fn set_cached_answer(cache: &SnappedWindowCache, slot: &CompatibleAnswerSlot, answer: &str) {
    if answer.len() > MAX_KEPT_BYTES {
        return;
    }
    let envelope = json!({ "answer": answer });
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
            api: CompatibleQueryApi::Prometheus,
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
            api: CompatibleQueryApi::Prometheus,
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
            api: CompatibleQueryApi::Prometheus,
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
            api: CompatibleQueryApi::Prometheus,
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
        })
        .to_string();
        set_cached_answer(&cache, &slot1, &payload).await;
        let hit = get_cached_answer(&cache, &slot2)
            .await
            .ok_or("expected snapped cache hit")?;
        assert_eq!(hit, payload);
        assert!(get_cached_answer(&cache, &slot_other).await.is_none());

        let long = " ".repeat(MAX_KEPT_BYTES + 1);
        set_cached_answer(&cache, &slot_other, &long).await;
        assert!(get_cached_answer(&cache, &slot_other).await.is_none());
        Ok(())
    }

    #[test]
    fn why_a_query_answered_nothing_is_kept_for_a_minute_at_least() {
        const HOUR_MS: i64 = 3_600_000;
        let end = Utc.timestamp_millis_opt(1_700_000_000_000).single();
        for hours in [1, 24, 24 * 30] {
            let start = end.map(|end| end - chrono::Duration::milliseconds(hours * HOUR_MS));
            let answer = CompatibleAnswerRoute::QueryRange.bucket(start, end);
            let why = CompatibleAnswerRoute::WhyEmpty.bucket(start, end);
            assert_eq!(why.bucket_ms, answer.bucket_ms.max(60_000), "{hours} hours");
            assert_eq!(why.ttl_secs, answer.ttl_secs.max(60), "{hours} hours");
        }
    }
}
