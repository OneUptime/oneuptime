//! Live `GET /api/openapi/spec` HTTP handler with group scoping, LRU caching,
//! `spawn_blocking` CPU offloading, single-flight in-flight coalescing, and
//! bounded-queue `429 Retry-After: 10` backpressure (matching Node's `OpenAPI.ts`
//! and `OpenAPISpecThread.ts`, #12168, #16633).

use axum::body::Body;
use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use bytes::Bytes;
use moka::notification::RemovalCause;
use moka::sync::Cache as SyncCache;
use ou_http_kit::content_negotiation::{accepts_gzip, etag_for_encoding, if_none_match_matches};
use ou_runtime::app_metrics::cache::{
    count_cache_eviction, count_cache_lookups, CacheOutcome, CacheTier, EvictionReason,
};
use ou_schema_ir::{openapi_spec_group, OPENAPI_SPEC_GROUPS};
use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
use tokio::sync::{watch, Semaphore};

use super::*;

/// Seconds suggested in `Retry-After` when the OpenAPI build queue is saturated
/// (matches Node's `OPENAPI_SPEC_BUSY_RETRY_AFTER_IN_SECONDS`).
const OPENAPI_SPEC_BUSY_RETRY_AFTER_SECONDS: u64 = 10;

/// Maximum concurrent OpenAPI spec builds running on the blocking pool at once
/// (matches Node's single worker thread in `OpenAPISpecThread.ts`).
const DEFAULT_MAX_CONCURRENT_SPEC_BUILDS: usize = 1;

/// Maximum cold spec builds queued behind the active build before shedding load
/// with `429 Too Many Requests` (matches Node's `MAX_WAITING_OPENAPI_SPEC_BUILDS`).
const DEFAULT_MAX_WAITING_SPEC_BUILDS: usize = 8;

/// Refusal message returned on `429 Too Many Requests` when too many builds are queued.
const OPENAPI_SPEC_BUSY_MESSAGE: &str =
    "OneUptime is building other OpenAPI specifications. Try again in a few seconds.";

// ============================================================================
// Live HTTP Handler (`GET /api/openapi/spec`) with LRU Cache & Gzip/ETag
// ============================================================================

#[derive(Debug, Clone)]
pub(super) struct CachedSpecEntry {
    pub(super) gzip: Bytes,
    pub(super) etag_hash: String,
}

impl CachedSpecEntry {
    /// Distinct strong ETag per content encoding (RFC 9110 §8.8.3.3):
    /// `"{hash}-gzip"` for gzipped responses vs `"{hash}"` for raw JSON.
    pub(super) fn etag(&self, gzipped: bool) -> String {
        etag_for_encoding(&self.etag_hash, gzipped)
    }
}

type SpecBuildOutcome = Result<Arc<CachedSpecEntry>, OpenApiError>;
type InFlightRx = watch::Receiver<Option<SpecBuildOutcome>>;
type SpecBuilderFn =
    Arc<dyn Fn(&OpenApiBuildOptions) -> Result<GeneratedOpenApiSpec, OpenApiError> + Send + Sync>;

enum GetOrBuildError {
    Busy,
    Spec(OpenApiError),
}

/// Shared state serving `GET /api/openapi/spec` with LRU-cached scoped specs,
/// `spawn_blocking` offloading, single-flight coalescing, bounded build concurrency,
/// server URL substitution, `?output-type=csv` rejection, and gzip/ETag support.
pub struct OpenApiHttpState {
    api_version: String,
    server_url: String,
    spec_version: OpenApiVersion,
    pub(super) cache: SyncCache<String, Arc<CachedSpecEntry>>,
    in_flight: Arc<Mutex<HashMap<String, InFlightRx>>>,
    run_semaphore: Arc<Semaphore>,
    queue_semaphore: Arc<Semaphore>,
    builder: SpecBuilderFn,
}

impl std::fmt::Debug for OpenApiHttpState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenApiHttpState")
            .field("server_url", &self.server_url)
            .field("spec_version", &self.spec_version)
            .finish()
    }
}

impl OpenApiHttpState {
    /// Creates a new `OpenApiHttpState` with a 64-entry LRU cache and Node's
    /// bounded build queue (1 running + 8 waiting).
    pub fn new(
        api_version: impl Into<String>,
        server_url: impl Into<String>,
        spec_version: OpenApiVersion,
    ) -> Self {
        Self::with_limits_and_builder(
            api_version,
            server_url,
            spec_version,
            DEFAULT_MAX_CONCURRENT_SPEC_BUILDS,
            DEFAULT_MAX_WAITING_SPEC_BUILDS,
            Arc::new(generate_openapi_spec),
        )
    }

    /// Creates a new `OpenApiHttpState` with explicit concurrency/queue caps.
    pub fn with_concurrency_limits(
        api_version: impl Into<String>,
        server_url: impl Into<String>,
        spec_version: OpenApiVersion,
        max_concurrent_builds: usize,
        max_waiting_builds: usize,
    ) -> Self {
        Self::with_limits_and_builder(
            api_version,
            server_url,
            spec_version,
            max_concurrent_builds,
            max_waiting_builds,
            Arc::new(generate_openapi_spec),
        )
    }

    fn with_limits_and_builder(
        api_version: impl Into<String>,
        server_url: impl Into<String>,
        spec_version: OpenApiVersion,
        max_concurrent_builds: usize,
        max_waiting_builds: usize,
        builder: SpecBuilderFn,
    ) -> Self {
        let concurrent = max_concurrent_builds.max(1);
        let queue_cap = concurrent.saturating_add(max_waiting_builds);
        Self {
            api_version: api_version.into(),
            server_url: server_url.into(),
            spec_version,
            cache: SyncCache::builder()
                .max_capacity(OPENAPI_SPEC_CACHE_MAX_ENTRIES)
                .eviction_listener(|_k, _v, cause| match cause {
                    RemovalCause::Size => {
                        count_cache_eviction(CacheTier::MemoryLru, EvictionReason::Capacity, 1);
                    }
                    RemovalCause::Expired => {
                        count_cache_eviction(CacheTier::MemoryLru, EvictionReason::Ttl, 1);
                    }
                    RemovalCause::Explicit | RemovalCause::Replaced => {}
                })
                .build(),
            in_flight: Arc::new(Mutex::new(HashMap::new())),
            run_semaphore: Arc::new(Semaphore::new(concurrent)),
            queue_semaphore: Arc::new(Semaphore::new(queue_cap)),
            builder,
        }
    }

    async fn get_or_build(
        &self,
        groups: Option<BTreeSet<String>>,
        version_override: Option<OpenApiVersion>,
    ) -> Result<Arc<CachedSpecEntry>, GetOrBuildError> {
        // Validate group names up front before consuming cache/queue capacity
        // (matching Node's `OpenAPI.ts` validation before queuing on `OpenAPISpecThread`).
        if let Some(ref requested) = groups {
            for group in requested {
                if openapi_spec_group(group).is_none() {
                    return Err(GetOrBuildError::Spec(OpenApiError::UnknownGroup(
                        group.clone(),
                    )));
                }
            }
        }

        let version = version_override.unwrap_or(self.spec_version);
        let group_key = match &groups {
            None => "*".to_string(),
            Some(set) => set.iter().cloned().collect::<Vec<_>>().join(","),
        };
        let cache_key = if version == self.spec_version {
            group_key
        } else {
            format!("{}|{}", version.as_str(), group_key)
        };

        if let Some(hit) = self.cache.get(&cache_key) {
            count_cache_lookups(CacheTier::MemoryLru, CacheOutcome::Hit, 1);
            return Ok(hit);
        }

        // Coalesce concurrent cold requests for the same cache key onto a single build.
        let mut rx = {
            let mut in_flight = self
                .in_flight
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(hit) = self.cache.get(&cache_key) {
                count_cache_lookups(CacheTier::MemoryLru, CacheOutcome::Hit, 1);
                return Ok(hit);
            }
            if let Some(existing_rx) = in_flight.get(&cache_key) {
                existing_rx.clone()
            } else {
                let Ok(queue_permit) = Arc::clone(&self.queue_semaphore).try_acquire_owned() else {
                    return Err(GetOrBuildError::Busy);
                };
                count_cache_lookups(CacheTier::MemoryLru, CacheOutcome::Miss, 1);
                let (tx, rx) = watch::channel(None);
                in_flight.insert(cache_key.clone(), rx.clone());

                let options = OpenApiBuildOptions {
                    version,
                    api_version: self.api_version.clone(),
                    server_url: self.server_url.clone(),
                    groups,
                };
                let cache = self.cache.clone();
                let in_flight_map = Arc::clone(&self.in_flight);
                let run_semaphore = Arc::clone(&self.run_semaphore);
                let builder = Arc::clone(&self.builder);
                let key = cache_key.clone();

                tokio::spawn(async move {
                    let _queue_permit = queue_permit;
                    let outcome: SpecBuildOutcome = match run_semaphore.acquire_owned().await {
                        Ok(_run_permit) => {
                            match tokio::task::spawn_blocking(move || builder(&options)).await {
                                Ok(Ok(generated)) => {
                                    let entry = Arc::new(CachedSpecEntry {
                                        etag_hash: generated.gzip_sha256[..16].to_string(),
                                        gzip: generated.gzip_bytes,
                                    });
                                    cache.insert(key.clone(), Arc::clone(&entry));
                                    Ok(entry)
                                }
                                Ok(Err(err)) => Err(err),
                                Err(join_err) => Err(OpenApiError::Encoding(format!(
                                    "OpenAPI spec build task failed: {join_err}"
                                ))),
                            }
                        }
                        Err(_) => Err(OpenApiError::Encoding(
                            "OpenAPI spec build scheduler closed".to_string(),
                        )),
                    };
                    {
                        let mut guard = in_flight_map
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        guard.remove(&key);
                    }
                    let _ = tx.send(Some(outcome));
                });

                rx
            }
        };

        let result = rx
            .wait_for(Option::is_some)
            .await
            .map_err(|_| {
                GetOrBuildError::Spec(OpenApiError::Encoding(
                    "In-flight OpenAPI spec build channel closed".to_string(),
                ))
            })?
            .clone();

        match result {
            Some(Ok(entry)) => Ok(entry),
            Some(Err(err)) => Err(GetOrBuildError::Spec(err)),
            None => Err(GetOrBuildError::Spec(OpenApiError::Encoding(
                "In-flight OpenAPI spec build produced no result".to_string(),
            ))),
        }
    }

    /// Mounts `GET /api/openapi/spec` on an Axum `Router`.
    pub fn into_router(self: Arc<Self>) -> Router {
        Router::new()
            .route("/api/openapi/spec", get(serve_openapi_spec))
            .with_state(self)
    }
}

fn bad_request(message: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(serde_json::json!({ "error": message })),
    )
        .into_response()
}

/// Read as the pairs it is made of, so a parameter given twice is no error: each `group` may
/// hold one group or several with commas between them.
async fn serve_openapi_spec(
    State(state): State<Arc<OpenApiHttpState>>,
    headers: HeaderMap,
    Query(asked): Query<Vec<(String, String)>>,
) -> Response {
    let values_of = |name: &'static str| {
        asked
            .iter()
            .filter(move |(key, _)| key == name)
            .map(|(_, value)| value.trim())
    };
    if values_of("output-type").any(|output| output.eq_ignore_ascii_case("csv")) {
        return bad_request("The OpenAPI specification is served as JSON only. Ask for it without ?output-type=csv.");
    }

    let mut version_override = None;
    for version in values_of("version").filter(|version| !version.is_empty()) {
        version_override = match version {
            "3.0" | "3.0.0" => Some(OpenApiVersion::V3_0),
            "3.1" | "3.1.0" => Some(OpenApiVersion::V3_1),
            other => {
                return bad_request(&format!(
                    "Unsupported OpenAPI version '{other}'. Supported versions are 3.0 and 3.1."
                ))
            }
        };
    }

    let groups: BTreeSet<String> = values_of("group")
        .flat_map(|groups| groups.split(','))
        .map(|group| group.trim().to_ascii_lowercase())
        .filter(|group| !group.is_empty())
        .collect();
    let groups = (!groups.is_empty()).then_some(groups);

    let entry = match state.get_or_build(groups, version_override).await {
        Ok(e) => e,
        Err(GetOrBuildError::Busy) => return openapi_busy_response(),
        Err(GetOrBuildError::Spec(err)) => return openapi_error_response(&err),
    };

    let send_gzip = accepts_gzip(&headers);
    let etag = entry.etag(send_gzip);

    let mut resp_headers = HeaderMap::new();
    resp_headers.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    resp_headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=300"),
    );
    resp_headers.extend(
        HeaderValue::from_str(&etag)
            .ok()
            .map(|val| (header::ETAG, val)),
    );

    if if_none_match_matches(&headers, &etag) {
        return (StatusCode::NOT_MODIFIED, resp_headers).into_response();
    }

    resp_headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    if send_gzip {
        resp_headers.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
        return (StatusCode::OK, resp_headers, Body::from(entry.gzip.clone())).into_response();
    }

    let gzip_bytes = entry.gzip.clone();
    match tokio::task::spawn_blocking(move || gunzip(&gzip_bytes)).await {
        Ok(Ok(raw_json)) => (StatusCode::OK, resp_headers, Body::from(raw_json)).into_response(),
        Ok(Err(err)) => openapi_error_response(&err),
        Err(join_err) => openapi_error_response(&OpenApiError::Encoding(format!(
            "OpenAPI spec decompression task failed: {join_err}"
        ))),
    }
}

/// `429 Too Many Requests` with `Retry-After: 10` when the OpenAPI build queue is saturated.
fn openapi_busy_response() -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::RETRY_AFTER,
        HeaderValue::from(OPENAPI_SPEC_BUSY_RETRY_AFTER_SECONDS),
    );
    (
        StatusCode::TOO_MANY_REQUESTS,
        headers,
        Json(serde_json::json!({ "error": OPENAPI_SPEC_BUSY_MESSAGE })),
    )
        .into_response()
}

/// The answer to a spec that could not be built: 400 for an unknown `?group=`, 500 otherwise.
pub(super) fn openapi_error_response(err: &OpenApiError) -> Response {
    let (status, message) = match err {
        OpenApiError::UnknownGroup(g) => {
            let valid: Vec<&str> = OPENAPI_SPEC_GROUPS.iter().map(|group| group.key).collect();
            let valid = valid.join(", ");
            (
                StatusCode::BAD_REQUEST,
                format!("Unknown OpenAPI spec group: {g}. Choose one or more of: {valid}."),
            )
        }
        other => (StatusCode::INTERNAL_SERVER_ERROR, other.to_string()),
    };
    (status, Json(serde_json::json!({ "error": message }))).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::Request;
    use http_body_util::BodyExt as _;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Barrier;
    use tower::ServiceExt as _;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn fake_spec(tag: &str) -> Result<GeneratedOpenApiSpec, OpenApiError> {
        let document = serde_json::json!({
            "openapi": "3.1.0",
            "info": { "title": tag }
        });
        let json = document.to_string();
        let gzip_bytes = deterministic_gzip(json.as_bytes())?;
        let mut json_hasher = Sha256::new();
        json_hasher.update(json.as_bytes());
        let json_sha256 = hex::encode(json_hasher.finalize());
        let mut gzip_hasher = Sha256::new();
        gzip_hasher.update(&gzip_bytes);
        let gzip_sha256 = hex::encode(gzip_hasher.finalize());
        Ok(GeneratedOpenApiSpec {
            document,
            json_bytes: Bytes::from(json),
            gzip_bytes: Bytes::from(gzip_bytes),
            json_sha256,
            gzip_sha256,
            pg_model_count: 1,
            ch_model_count: 0,
        })
    }

    #[tokio::test]
    async fn coalesces_concurrent_cold_requests_for_same_group_and_caps_queue_with_429(
    ) -> TestResult {
        let build_calls = Arc::new(AtomicUsize::new(0));
        let started_first = Arc::new(tokio::sync::Notify::new());
        let release_first = Arc::new(Barrier::new(2));

        let calls_clone = Arc::clone(&build_calls);
        let started_clone = Arc::clone(&started_first);
        let release_clone = Arc::clone(&release_first);
        let builder: SpecBuilderFn = Arc::new(move |opts: &OpenApiBuildOptions| {
            let n = calls_clone.fetch_add(1, Ordering::SeqCst);
            let label = opts
                .groups
                .as_ref()
                .map(|g| g.iter().cloned().collect::<Vec<_>>().join(","))
                .unwrap_or_else(|| "all".to_string());
            if n == 0 {
                started_clone.notify_one();
                release_clone.wait();
            }
            fake_spec(&label)
        });

        // 1 concurrent + 1 waiting => capacity 2 distinct cold builds.
        let state = Arc::new(OpenApiHttpState::with_limits_and_builder(
            "1.0.0",
            "https://example.test/api",
            OpenApiVersion::V3_1,
            1,
            1,
            builder,
        ));
        let router = state.into_router();

        let send = |router: Router, uri: &'static str, gzip: bool| {
            tokio::spawn(async move {
                let mut builder = Request::builder().uri(uri);
                if gzip {
                    builder = builder.header(header::ACCEPT_ENCODING, "gzip");
                }
                let req = builder.body(Body::empty()).map_err(|e| e.to_string())?;
                match router.oneshot(req).await {
                    Ok(resp) => Ok::<_, String>(resp),
                    Err(never) => match never {},
                }
            })
        };

        // Fire 3 concurrent requests for the SAME cold group ("incidents") -> coalesced into 1 build!
        let f1 = send(router.clone(), "/api/openapi/spec?group=incidents", true);
        started_first.notified().await;

        let f2 = send(router.clone(), "/api/openapi/spec?group=incidents", false);
        let f3 = send(router.clone(), "/api/openapi/spec?group=incidents", true);

        // Occupy the 1 waiting slot with a second distinct group ("monitors").
        let f_wait = send(router.clone(), "/api/openapi/spec?group=monitors", false);
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;

        // A 3rd distinct cold group ("alerts") exceeds max_concurrent + max_waiting -> 429 Retry-After: 10!
        let busy_resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/openapi/spec?group=alerts")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(busy_resp.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(
            busy_resp
                .headers()
                .get(header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok()),
            Some("10")
        );

        // An unknown group still fails fast with 400 even while the queue is saturated!
        let bad_resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/openapi/spec?group=nonexistent-group")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(bad_resp.status(), StatusCode::BAD_REQUEST);

        // Release the first build so all coalesced callers + waiting build finish cleanly.
        release_first.wait();
        let resp1 = f1.await??;
        let resp2 = f2.await??;
        let resp3 = f3.await??;
        let resp_wait = f_wait.await??;

        assert_eq!(resp1.status(), StatusCode::OK);
        assert_eq!(resp2.status(), StatusCode::OK);
        assert_eq!(resp3.status(), StatusCode::OK);
        assert_eq!(resp_wait.status(), StatusCode::OK);

        // Uncompressed response went through offloaded spawn_blocking gunzip cleanly!
        let plain_body = resp2.into_body().collect().await?.to_bytes();
        assert!(std::str::from_utf8(&plain_body)?.contains(r#""title":"incidents""#));

        // Exactly 2 total builds ran: 1 for the 3 coalesced "incidents" requests + 1 for "monitors".
        assert_eq!(build_calls.load(Ordering::SeqCst), 2);
        Ok(())
    }
}
