//! Public `.ics` calendar feed serving and authenticated calendar feed management handlers,
//! split into dispatch/HTTP (`mod.rs`), scheduled maintenance rendering (`maintenance_render`),
//! on-call rendering (`on_call_render`), and feed management (`management`).

mod maintenance_render;
mod management;
mod on_call_render;

use maintenance_render::serve_maintenance_feed;
pub(super) use management::{
    build_feed_status_json, on_call_my_shifts, on_call_user_feed_current, on_call_user_feed_rotate,
    publish_or_enable_feed, rotate_existing_feed, tell_link_turned_on,
};
use on_call_render::{serve_on_call_feed, OnCallFeedRequest};

use super::{
    hash_calendar_feed_token, is_valid_calendar_token_shape, CALENDAR_FEED_ALLOWED_METHODS,
};
use crate::oncall_calendar_feed as oncall;
use crate::state::{CalendarFeedKind, CalendarFeedRecord, PlatformDomainState};
use crate::{PlatformError, RequestHeaders};
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Duration, Utc};
use ou_security::{OnCallCalendarFeedRateLimit, RateLimitDecision};
use sha2::{Digest as _, Sha256};
use std::collections::HashMap;
use std::sync::Arc;

// ============================================================================
// Public .ics Calendar Feed Handlers
// ============================================================================

pub(super) async fn calendar_feed_fallback(method: Method) -> Response {
    if method == Method::OPTIONS {
        return (
            StatusCode::OK,
            [(
                header::ALLOW,
                HeaderValue::from_static(CALENDAR_FEED_ALLOWED_METHODS),
            )],
        )
            .into_response();
    }
    if method != Method::GET && method != Method::HEAD {
        return PlatformError::MethodNotAllowed {
            message: "Calendar feeds are read with GET on their full URL.".to_string(),
            allow: CALENDAR_FEED_ALLOWED_METHODS,
        }
        .into_response();
    }
    PlatformError::NotFound("Not found.".to_string()).into_response()
}

pub(super) async fn public_on_call_user_dispatch(
    State(state): State<Arc<PlatformDomainState>>,
    method: Method,
    headers: RequestHeaders,
    Path(rest): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let parts: Vec<&str> = rest.trim_matches('/').split('/').collect();
    if let [token, "shifts.ics"] = parts.as_slice() {
        let schedule_filter = query.get("schedule").map(String::as_str);
        return serve_public_ics_feed(
            &state,
            CalendarFeedKind::OnCallUser,
            method,
            &headers,
            token,
            schedule_filter,
        )
        .await;
    }
    calendar_feed_fallback(method).await
}

pub(super) async fn public_on_call_schedule_dispatch(
    State(state): State<Arc<PlatformDomainState>>,
    method: Method,
    headers: RequestHeaders,
    Path(rest): Path<String>,
) -> Response {
    let parts: Vec<&str> = rest.trim_matches('/').split('/').collect();
    if let [token, "schedule.ics"] = parts.as_slice() {
        return serve_public_ics_feed(
            &state,
            CalendarFeedKind::OnCallSchedule,
            method,
            &headers,
            token,
            None,
        )
        .await;
    }
    calendar_feed_fallback(method).await
}

pub(super) async fn public_on_call_project_dispatch(
    State(state): State<Arc<PlatformDomainState>>,
    method: Method,
    headers: RequestHeaders,
    Path(rest): Path<String>,
) -> Response {
    let parts: Vec<&str> = rest.trim_matches('/').split('/').collect();
    if let [token, "project.ics"] = parts.as_slice() {
        return serve_public_ics_feed(
            &state,
            CalendarFeedKind::OnCallProject,
            method,
            &headers,
            token,
            None,
        )
        .await;
    }
    calendar_feed_fallback(method).await
}

pub(super) async fn public_maintenance_project_dispatch(
    State(state): State<Arc<PlatformDomainState>>,
    method: Method,
    headers: RequestHeaders,
    Path(rest): Path<String>,
) -> Response {
    let parts: Vec<&str> = rest.trim_matches('/').split('/').collect();
    if let [token, "maintenance.ics"] = parts.as_slice() {
        return serve_public_ics_feed(
            &state,
            CalendarFeedKind::ScheduledMaintenanceProject,
            method,
            &headers,
            token,
            None,
        )
        .await;
    }
    calendar_feed_fallback(method).await
}

pub(super) async fn serve_public_ics_feed(
    state: &PlatformDomainState,
    kind: CalendarFeedKind,
    method: Method,
    headers: &RequestHeaders,
    token: &str,
    schedule_filter: Option<&str>,
) -> Response {
    if method == Method::OPTIONS {
        return (
            StatusCode::OK,
            [(
                header::ALLOW,
                HeaderValue::from_static(CALENDAR_FEED_ALLOWED_METHODS),
            )],
        )
            .into_response();
    }
    if method != Method::GET && method != Method::HEAD {
        return PlatformError::MethodNotAllowed {
            message: "Calendar feeds are read with GET on their full URL.".to_string(),
            allow: CALENDAR_FEED_ALLOWED_METHODS,
        }
        .into_response();
    }

    // 1. Kill switch (on-call feeds)
    if kind != CalendarFeedKind::ScheduledMaintenanceProject
        && state.config.is_calendar_feed_disabled()
    {
        return PlatformError::ServiceUnavailable {
            message: "On-call calendar feeds are disabled on this OneUptime instance.".to_string(),
            retry_after_secs: Some(state.config.calendar_kill_switch_retry_after_secs),
        }
        .into_response();
    }

    // 2. Rate limit (fail-open token-hash + IP counters)
    let token_key = OnCallCalendarFeedRateLimit::resolve_token_key(Some(token));
    // An address that cannot be told shares one bucket with the others.
    let client_ip = headers.client_ip().unwrap_or("unknown");
    if let RateLimitDecision::RateLimited {
        retry_after_seconds,
        ..
    } = state
        .calendar_rate_limit
        .consume(&token_key, client_ip)
        .await
    {
        return PlatformError::TooManyRequests {
            message: "Too many requests. Please try again later.".to_string(),
            retry_after_secs: retry_after_seconds.max(1),
        }
        .into_response();
    }

    // 3. Token shape guard (43-char base64url)
    if !is_valid_calendar_token_shape(token) {
        return PlatformError::NotFound("Not found.".to_string()).into_response();
    }

    // 4. A personal feed's `?schedule=` that is not an id answers as an unknown link does:
    // a URL its owner believed filtered never shows the whole feed (`readScheduleFilter`).
    let schedule_filter = match schedule_filter.map(str::trim).filter(|f| !f.is_empty()) {
        Some(filter) if crate::pg_store::id_of(filter).is_none() => {
            return PlatformError::NotFound("Not found.".to_string()).into_response();
        }
        filter => filter,
    };

    // 5. Unkeyed SHA-256 lookup (current hash or 30-day rotated grace hash)
    let hash = hash_calendar_feed_token(token);
    let found = match state
        .store
        .find_calendar_feed_by_token_hash(kind, &hash)
        .await
    {
        Ok(found) => found,
        Err(err) => return err.into_response(),
    };
    let Some((feed, matched_previous)) = found else {
        return PlatformError::NotFound("Not found.".to_string()).into_response();
    };

    // 6. A rotated-out link past its 30 days is as unknown as any other.
    let now = state.config.now();
    if matched_previous && !feed.previous_token_expires_at.is_some_and(|exp| now < exp) {
        return PlatformError::NotFound("Not found.".to_string()).into_response();
    }

    if kind == CalendarFeedKind::ScheduledMaintenanceProject {
        return serve_maintenance_feed(state, &method, headers, &feed, matched_previous, now).await;
    }
    serve_on_call_feed(
        state,
        &method,
        headers,
        &OnCallFeedRequest {
            feed: &feed,
            matched_previous,
            hash: &hash,
            schedule_filter,
            now,
        },
    )
    .await
}

/// What a served fetch of a calendar feed tells its settings (`recordFetch`): one more fetch,
/// when, the kind of calendar app (never the raw `User-Agent`), and whether what it was served
/// left events out (an on-call feed's alone); written for a `GET` at most once in five
/// minutes (`shouldRecordFetch`). The calendar is sent whether or not this could be written.
pub(super) async fn record_feed_fetch(
    state: &PlatformDomainState,
    feed: &CalendarFeedRecord,
    method: &Method,
    headers: &HeaderMap,
    now: DateTime<Utc>,
    truncated: bool,
) {
    if !oncall::should_record_fetch(*method == Method::GET, feed.last_fetched_at, now) {
        return;
    }
    let user_agent = headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok());
    let mut fetched = feed.clone();
    fetched.fetch_count = fetched.fetch_count.saturating_add(1);
    fetched.last_fetched_at = Some(now);
    fetched.last_fetched_client = Some(
        oncall::classify_calendar_client(user_agent)
            .unwrap_or("Other")
            .to_string(),
    );
    fetched.last_render_truncated = truncated;
    if let Err(err) = state.store.record_calendar_feed_fetch(&fetched).await {
        tracing::warn!(%err, feed_id = %feed.id, "could not record a calendar feed's fetch");
    }
}

/// How long a calendar may be kept by its client (`CALENDAR_RESPONSE_MAX_AGE_SECONDS`).
pub(super) const CALENDAR_RESPONSE_MAX_AGE_SECONDS: i64 = 300;

/// An instant as HTTP dates are written (`Date.toUTCString`).
pub(super) fn http_date(at: DateTime<Utc>) -> String {
    at.format("%a, %d %b %Y %H:%M:%S GMT").to_string()
}

/// Whether the client's copy is the one it would be sent (Express's `req.fresh`): a request
/// that asks with neither `If-None-Match` nor `If-Modified-Since`, or with
/// `Cache-Control: no-cache`, never is; `If-None-Match` must name this `ETag` (`*` names any),
/// and `If-Modified-Since` must be no earlier than `Last-Modified`.
pub(super) fn is_fresh(req_headers: &HeaderMap, etag: &str, last_modified: DateTime<Utc>) -> bool {
    let text = |name: header::HeaderName| req_headers.get(name).and_then(|v| v.to_str().ok());
    let modified_since = text(header::IF_MODIFIED_SINCE);
    let none_match = text(header::IF_NONE_MATCH);
    if modified_since.is_none() && none_match.is_none() {
        return false;
    }
    let asks_no_cache = text(header::CACHE_CONTROL).is_some_and(|value| {
        value
            .split(',')
            .any(|directive| directive.trim() == "no-cache")
    });
    if asks_no_cache {
        return false;
    }
    if let Some(none_match) = none_match.filter(|value| *value != "*") {
        let weak = format!("W/{etag}");
        let named = none_match
            .split([',', ' '])
            .map(str::trim)
            .filter(|tag| !tag.is_empty())
            .any(|tag| tag == etag || tag == weak || format!("W/{tag}") == etag);
        if !named {
            return false;
        }
    }
    if let Some(since) = modified_since {
        let Ok(since) = DateTime::parse_from_rfc2822(since.trim()) else {
            return false;
        };
        if last_modified.timestamp() > since.timestamp() {
            return false;
        }
    }
    true
}

pub(super) fn compute_strong_etag(body: &str) -> String {
    let digest = hex::encode(Sha256::digest(body.as_bytes()));
    format!("\"{}\"", &digest[..32])
}

/// `Response.sendCalendarResponse`'s headers, with a 304 for a matching `If-None-Match`.
pub(super) fn build_ics_http_response(
    body: &str,
    etag: &str,
    last_modified: DateTime<Utc>,
    disposition: &'static str,
    warning: Option<&'static str>,
    req_headers: &HeaderMap,
    is_head: bool,
) -> Response {
    let headers = (
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/calendar; charset=utf-8"),
            ),
            (
                header::CONTENT_DISPOSITION,
                HeaderValue::from_static(disposition),
            ),
            (
                header::CACHE_CONTROL,
                HeaderValue::from_static("private, max-age=300"),
            ),
            (
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            ),
            (
                header::HeaderName::from_static("x-robots-tag"),
                HeaderValue::from_static("noindex"),
            ),
        ],
        [
            (header::ETAG, etag.to_string()),
            (header::LAST_MODIFIED, http_date(last_modified)),
            (
                header::EXPIRES,
                http_date(Utc::now() + Duration::seconds(CALENDAR_RESPONSE_MAX_AGE_SECONDS)),
            ),
        ],
        warning.map(|w| [(header::WARNING, HeaderValue::from_static(w))]),
    );

    if is_fresh(req_headers, etag, last_modified) {
        return (StatusCode::NOT_MODIFIED, headers, ()).into_response();
    }
    if is_head {
        return (StatusCode::OK, headers, ()).into_response();
    }
    (StatusCode::OK, headers, body.to_string()).into_response()
}
