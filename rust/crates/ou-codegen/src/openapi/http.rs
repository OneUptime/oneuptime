//! Live `GET /api/openapi/spec` HTTP handler with group scoping and LRU caching.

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
use serde::Deserialize;
use std::collections::BTreeSet;
use std::sync::Arc;

use super::*;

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

/// Shared state serving `GET /api/openapi/spec` with LRU-cached scoped specs,
/// server URL substitution, `?output-type=csv` rejection, and gzip/ETag support.
pub struct OpenApiHttpState {
    api_version: String,
    server_url: String,
    spec_version: OpenApiVersion,
    pub(super) cache: SyncCache<String, Arc<CachedSpecEntry>>,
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
    /// Creates a new `OpenApiHttpState` with a 64-entry LRU cache.
    pub fn new(
        api_version: impl Into<String>,
        server_url: impl Into<String>,
        spec_version: OpenApiVersion,
    ) -> Self {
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
        }
    }

    fn get_or_build(
        &self,
        groups: Option<BTreeSet<String>>,
        version_override: Option<OpenApiVersion>,
    ) -> Result<Arc<CachedSpecEntry>, OpenApiError> {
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
        count_cache_lookups(CacheTier::MemoryLru, CacheOutcome::Miss, 1);
        let generated = generate_openapi_spec(&OpenApiBuildOptions {
            version,
            api_version: self.api_version.clone(),
            server_url: self.server_url.clone(),
            groups,
        })?;
        let entry = Arc::new(CachedSpecEntry {
            etag_hash: generated.gzip_sha256[..16].to_string(),
            gzip: generated.gzip_bytes,
        });
        self.cache.insert(cache_key, Arc::clone(&entry));
        Ok(entry)
    }

    /// Mounts `GET /api/openapi/spec` on an Axum `Router`.
    pub fn into_router(self: Arc<Self>) -> Router {
        Router::new()
            .route("/api/openapi/spec", get(serve_openapi_spec))
            .with_state(self)
    }
}

#[derive(Debug, Deserialize)]
struct OpenApiQuery {
    #[serde(rename = "output-type")]
    output_type: Option<String>,
    group: Option<String>,
    version: Option<String>,
}

async fn serve_openapi_spec(
    State(state): State<Arc<OpenApiHttpState>>,
    headers: HeaderMap,
    Query(q): Query<OpenApiQuery>,
) -> Response {
    if q.output_type
        .as_deref()
        .is_some_and(|v| v.eq_ignore_ascii_case("csv"))
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": "The OpenAPI specification is served as JSON only. Ask for it without ?output-type=csv."
            })),
        )
            .into_response();
    }

    let version_override = match q.version.as_deref().map(str::trim) {
        None | Some("") => None,
        Some("3.0" | "3.0.0") => Some(OpenApiVersion::V3_0),
        Some("3.1" | "3.1.0") => Some(OpenApiVersion::V3_1),
        Some(other) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "error": format!("Unsupported OpenAPI version '{other}'. Supported versions are 3.0 and 3.1.")
                })),
            )
                .into_response();
        }
    };

    let groups: Option<BTreeSet<String>> = q.group.as_deref().and_then(|raw| {
        let parsed: BTreeSet<String> = raw
            .split(',')
            .map(|part| part.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
        if parsed.is_empty() {
            None
        } else {
            Some(parsed)
        }
    });

    let entry = match state.get_or_build(groups, version_override) {
        Ok(e) => e,
        Err(err) => return openapi_error_response(&err),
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

    gunzip(&entry.gzip)
        .map(|raw_json| (StatusCode::OK, resp_headers, Body::from(raw_json)).into_response())
        .unwrap_or_else(|err| openapi_error_response(&err))
}

/// The answer to a spec that could not be built: 400 for an unknown `?group=`, 500 otherwise.
pub(super) fn openapi_error_response(err: &OpenApiError) -> Response {
    let (status, message) = match err {
        OpenApiError::UnknownGroup(g) => {
            let valid = API_RESOURCE_CATEGORIES.join(", ");
            (
                StatusCode::BAD_REQUEST,
                format!("Unknown OpenAPI spec group: {g}. Choose one or more of: {valid}."),
            )
        }
        other => (StatusCode::INTERNAL_SERVER_ERROR, other.to_string()),
    };
    (status, Json(serde_json::json!({ "error": message }))).into_response()
}
