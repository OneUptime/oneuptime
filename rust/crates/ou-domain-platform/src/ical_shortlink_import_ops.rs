//! Phase 5.9:
//! - RFC 5545 `.ics` Calendar Feeds (`OnCallCalendarAPI`, `ScheduledMaintenanceCalendarAPI`,
//!   `ICalendar`, `CalendarFeedToken`)
//! - `ShortLinkAPI` (8-char `shortId`, `"status"` health check, 3-day billing TTL)
//! - `ToolImportAPI` (human-only; reads and imports queued as Worker jobs, see
//!   `crate::tool_import`)
//! - `StatusAPI` & `VersionAPI` (mounted on both `/{appName}` and `/`, 5s TTL cache for
//!   success & failure, single-flight deduplication, 3500ms `/status/ready` ceiling,
//!   process-only `/status/live`).

use crate::calendar_feed_cache::{CachedCalendarBody, FeedCacheKeys};
use crate::state::{
    CachedHealthOutcome, CalendarFeedKind, CalendarFeedRecord, CalendarFeedSchedule,
    PlatformDomainState, ShortLinkRecord, StoreResult,
};
use crate::{
    assert_authenticated_project_member, assert_can_write, assert_on_plan, PlatformError,
    RequestHeaders,
};
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post};
use axum::{Json, Router};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{DatabaseRequestType, PlanType};
use ou_security::{OnCallCalendarFeedRateLimit, RateLimitDecision};
use rand::RngCore;
use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use tokio::sync::watch;
use uuid::Uuid;

// ============================================================================
// Constants
// ============================================================================

/// RFC 5545 line break (`CRLF`).
pub const ICALENDAR_LINE_BREAK: &str = "\r\n";
/// RFC 5545 §3.1 maximum physical line octets excluding CRLF.
pub const ICALENDAR_MAX_LINE_OCTETS: usize = 75;
/// Calendar feed token length (32 CSPRNG bytes -> 43 base64url chars).
pub const CALENDAR_FEED_TOKEN_LENGTH: usize = 43;
/// Grace period in days for a rotated-out calendar token (serves 200 empty VCALENDAR).
pub const PREVIOUS_TOKEN_GRACE_DAYS: i64 = 30;
/// Maximum VEVENT items rendered in one `.ics` response (auto-shrinks `future_days`).
pub const CALENDAR_MAX_EVENTS: usize = 5000;
/// Default past days for on-call calendar feeds (max 60).
pub const DEFAULT_ON_CALL_PAST_DAYS: u32 = 2;
/// Max past days for on-call calendar feeds.
pub const MAX_ON_CALL_PAST_DAYS: u32 = 60;
/// Default future days for on-call calendar feeds (7..=180).
pub const DEFAULT_ON_CALL_FUTURE_DAYS: u32 = 90;
/// Min future days for on-call calendar feeds.
pub const MIN_ON_CALL_FUTURE_DAYS: u32 = 7;
/// Max future days for on-call calendar feeds.
pub const MAX_ON_CALL_FUTURE_DAYS: u32 = 180;
/// Allowed HTTP methods on public `.ics` feed routes.
pub const CALENDAR_FEED_ALLOWED_METHODS: &str = "GET, HEAD, OPTIONS";
/// Stale-while-error `Warning` header value.
pub const STALE_WARNING_HEADER: &str = "110 - \"Response is Stale\"";
/// ShortLink billing TTL in days (`3` days when `IsBillingEnabled`).
pub const SHORT_LINK_BILLING_TTL_DAYS: i64 = 3;
/// Max runs returned by `GET /tool-import/runs`.
pub const TOOL_IMPORT_RUN_LIST_LIMIT: usize = 20;

// ============================================================================
// RFC 5545 iCalendar Serializer (`ICalendar`)
// ============================================================================

/// Calendar-level metadata for RFC 5545 serialization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ICalendarMeta {
    /// `PRODID` (e.g., `"-//OneUptime//On-Call Calendar Feed//EN"`).
    pub product_id: String,
    /// `NAME` (RFC 7986).
    pub name: Option<String>,
    /// `X-WR-CALNAME` (defaults to `name`).
    pub display_name: Option<String>,
    /// `X-WR-CALDESC`.
    pub description: Option<String>,
    /// `X-WR-TIMEZONE` (display hint only; never emits `VTIMEZONE`/`TZID`).
    pub timezone: Option<String>,
    /// ISO 8601 duration (e.g., `"PT1H"`) emitted as BOTH `REFRESH-INTERVAL;VALUE=DURATION`
    /// and `X-PUBLISHED-TTL`.
    pub refresh_interval: Option<String>,
    /// Calendar-level `LAST-MODIFIED`.
    pub last_modified: Option<DateTime<Utc>>,
}

/// One RFC 5545 `VEVENT` entry (strictly UTC, no `VALARM`/`RRULE`/`CLASS`/`ORGANIZER`/`ATTENDEE`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ICalendarEvent {
    /// Stable globally unique identifier.
    pub uid: String,
    /// `DTSTAMP` (set to feed's `last_modified` for deterministic ETags).
    pub dt_stamp: DateTime<Utc>,
    /// Inclusive UTC start instant (`DTSTART:...Z`).
    pub start: DateTime<Utc>,
    /// Exclusive UTC end instant (`DTEND:...Z`, strictly after `start`).
    pub end: DateTime<Utc>,
    /// Event summary (`SUMMARY`).
    pub summary: String,
    /// Optional description (`DESCRIPTION`).
    pub description: Option<String>,
    /// Optional location (`LOCATION`).
    pub location: Option<String>,
    /// Optional URI (`URL`).
    pub url: Option<String>,
    /// Optional per-event `LAST-MODIFIED`.
    pub last_modified: Option<DateTime<Utc>>,
    /// Optional non-negative `SEQUENCE`.
    pub sequence: Option<u32>,
    /// Optional `STATUS` (`CONFIRMED`, `TENTATIVE`, `CANCELLED`).
    pub status: Option<&'static str>,
    /// Optional `TRANSP` (`OPAQUE`, `TRANSPARENT`).
    pub transparency: Option<&'static str>,
    /// Optional `CATEGORIES`.
    pub categories: Vec<String>,
}

/// RFC 5545 §3.3.11 TEXT escaping: escapes `\`, `;`, `,`, converts `\n` -> `\n`,
/// keeps `\t`, drops `\r` and all other control characters (`< 0x20` and `0x7F`).
pub fn ics_escape_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            ';' => out.push_str("\\;"),
            ',' => out.push_str("\\,"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push('\t'),
            c if (c as u32) < 0x20 || (c as u32) == 0x7F => {}
            other => out.push(other),
        }
    }
    out
}

/// Formats an instant as RFC 5545 §3.3.5 UTC form #2 (`YYYYMMDDTHHMMSSZ`).
pub fn ics_format_utc(dt: DateTime<Utc>) -> String {
    dt.format("%Y%m%dT%H%M%SZ").to_string()
}

/// Strips raw CR/LF line breaks from non-TEXT values (such as `URL`).
fn strip_line_breaks(s: &str) -> String {
    s.chars().filter(|&c| c != '\r' && c != '\n').collect()
}

/// Validates an ISO 8601 duration (e.g. `PT1H`, `P1D`, `PT15M`, `P1W`) as
/// `ICalendar.validateDuration` does: trimmed and upper-cased as JavaScript
/// does, matching `ISO_8601_DURATION_REGEX`, and not `P` or `PT` alone.
pub fn validate_iso_duration(raw: &str) -> Result<String, PlatformError> {
    let duration = js_trim(raw).to_uppercase();
    if duration == "P" || duration == "PT" || !is_iso_8601_duration(&duration) {
        return Err(PlatformError::BadData(format!(
            "iCalendar refresh interval must be an ISO 8601 duration, got \"{raw}\""
        )));
    }
    Ok(duration)
}

/// `String.prototype.trim`: Unicode white space and U+FEFF, but not U+0085.
fn js_trim(s: &str) -> &str {
    s.trim_matches(|c: char| (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}')
}

/// `^P(?:\d+W|(?:\d+D)?(?:T(?:\d+H)?(?:\d+M)?(?:\d+S)?)?)$`
fn is_iso_8601_duration(duration: &str) -> bool {
    let Some(body) = duration.strip_prefix('P') else {
        return false;
    };
    if let Some(weeks) = body.strip_suffix('W') {
        return is_ascii_number(weeks);
    }
    let (days, time) = match body.split_once('T') {
        Some((days, time)) => (days, Some(time)),
        None => (body, None),
    };
    let days_match = days.is_empty() || days.strip_suffix('D').is_some_and(is_ascii_number);
    days_match && time.is_none_or(is_hours_minutes_seconds)
}

/// `(?:\d+H)?(?:\d+M)?(?:\d+S)?`, the whole of `time`.
fn is_hours_minutes_seconds(time: &str) -> bool {
    let mut rest = time;
    for unit in ['H', 'M', 'S'] {
        if let Some((number, after)) = rest.split_once(unit) {
            if is_ascii_number(number) {
                rest = after;
            }
        }
    }
    rest.is_empty()
}

/// `\d+`
fn is_ascii_number(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// Folds a single logical RFC 5545 content line at **75 octets** on valid UTF-8
/// scalar boundaries (§3.1). Continuation lines start with a single `' '` that
/// counts toward their 75-octet budget.
pub fn ics_fold_line(line: &str) -> String {
    if line.len() <= ICALENDAR_MAX_LINE_OCTETS {
        return line.to_string();
    }
    let mut pieces: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut budget: usize = ICALENDAR_MAX_LINE_OCTETS;

    for ch in line.chars() {
        // No character is longer than a budget, so a piece cut here holds one.
        if current.len() + ch.len_utf8() > budget {
            pieces.push(std::mem::take(&mut current));
            budget = ICALENDAR_MAX_LINE_OCTETS - 1;
        }
        current.push(ch);
    }
    // The line is longer than a budget: the last piece holds its last character.
    pieces.push(current);
    pieces.join("\r\n ")
}

/// Reverses RFC 5545 line folding (`\r\n ` or `\r\n\t`), as `ICalendar.unfold`'s
/// `/\r\n[ \t]/g` does.
pub fn ics_unfold(body: &str) -> String {
    let mut out = String::with_capacity(body.len());
    let mut rest = body;
    loop {
        if let Some(after) = rest
            .strip_prefix("\r\n ")
            .or_else(|| rest.strip_prefix("\r\n\t"))
        {
            rest = after;
            continue;
        }
        let mut chars = rest.chars();
        let Some(ch) = chars.next() else {
            break;
        };
        out.push(ch);
        rest = chars.as_str();
    }
    out
}

/// Serializes an RFC 5545 `VCALENDAR` document in deterministic property order,
/// with CRLF line breaks and 75-octet UTF-8 boundary folding.
pub fn serialize_icalendar(
    meta: &ICalendarMeta,
    events: &[ICalendarEvent],
) -> Result<String, PlatformError> {
    let mut lines: Vec<String> = Vec::with_capacity(16 + events.len() * 10);
    lines.push("BEGIN:VCALENDAR".to_string());
    lines.push("VERSION:2.0".to_string());
    lines.push(format!("PRODID:{}", strip_line_breaks(&meta.product_id)));
    lines.push("CALSCALE:GREGORIAN".to_string());

    if let Some(ref name) = meta.name {
        if !name.is_empty() {
            lines.push(format!("NAME:{}", ics_escape_text(name)));
        }
    }
    let display_name = meta
        .display_name
        .as_deref()
        .filter(|s| !s.is_empty())
        .or_else(|| meta.name.as_deref().filter(|s| !s.is_empty()));
    if let Some(dn) = display_name {
        lines.push(format!("X-WR-CALNAME:{}", ics_escape_text(dn)));
    }
    if let Some(ref desc) = meta.description {
        if !desc.is_empty() {
            lines.push(format!("X-WR-CALDESC:{}", ics_escape_text(desc)));
        }
    }
    if let Some(ref tz) = meta.timezone {
        if !tz.is_empty() {
            lines.push(format!("X-WR-TIMEZONE:{}", ics_escape_text(tz)));
        }
    }
    if let Some(ref refresh) = meta.refresh_interval {
        let dur = validate_iso_duration(refresh)?;
        lines.push(format!("REFRESH-INTERVAL;VALUE=DURATION:{dur}"));
        lines.push(format!("X-PUBLISHED-TTL:{dur}"));
    }
    if let Some(lm) = meta.last_modified {
        lines.push(format!("LAST-MODIFIED:{}", ics_format_utc(lm)));
    }

    for ev in events {
        if ev.uid.trim().is_empty() {
            return Err(PlatformError::BadData(
                "iCalendar event UID must not be empty".to_string(),
            ));
        }
        if ev.end <= ev.start {
            return Err(PlatformError::BadData(format!(
                "iCalendar event {} must end after it starts",
                ev.uid
            )));
        }
        lines.push("BEGIN:VEVENT".to_string());
        lines.push(format!("UID:{}", ics_escape_text(&ev.uid)));
        lines.push(format!("DTSTAMP:{}", ics_format_utc(ev.dt_stamp)));
        if let Some(lm) = ev.last_modified {
            lines.push(format!("LAST-MODIFIED:{}", ics_format_utc(lm)));
        }
        if let Some(seq) = ev.sequence {
            lines.push(format!("SEQUENCE:{seq}"));
        }
        lines.push(format!("DTSTART:{}", ics_format_utc(ev.start)));
        lines.push(format!("DTEND:{}", ics_format_utc(ev.end)));
        lines.push(format!("SUMMARY:{}", ics_escape_text(&ev.summary)));
        if let Some(ref desc) = ev.description {
            if !desc.is_empty() {
                lines.push(format!("DESCRIPTION:{}", ics_escape_text(desc)));
            }
        }
        if let Some(ref loc) = ev.location {
            if !loc.is_empty() {
                lines.push(format!("LOCATION:{}", ics_escape_text(loc)));
            }
        }
        if let Some(ref url) = ev.url {
            if !url.is_empty() {
                lines.push(format!("URL:{}", strip_line_breaks(url)));
            }
        }
        if let Some(status) = ev.status {
            lines.push(format!("STATUS:{status}"));
        }
        if let Some(transp) = ev.transparency {
            lines.push(format!("TRANSP:{transp}"));
        }
        if !ev.categories.is_empty() {
            let escaped: Vec<String> = ev.categories.iter().map(|c| ics_escape_text(c)).collect();
            lines.push(format!("CATEGORIES:{}", escaped.join(",")));
        }
        lines.push("END:VEVENT".to_string());
    }

    lines.push("END:VCALENDAR".to_string());

    let mut out = String::new();
    for line in lines {
        out.push_str(&ics_fold_line(&line));
        out.push_str(ICALENDAR_LINE_BREAK);
    }
    Ok(out)
}

// ============================================================================
// Calendar Feed Token Helpers
// ============================================================================

/// Mints a fresh 43-character base64url capability token from 32 CSPRNG bytes.
pub fn mint_calendar_feed_token() -> String {
    let mut raw = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut raw);
    URL_SAFE_NO_PAD.encode(raw)
}

/// Computes the unkeyed lowercase SHA-256 hex digest of a calendar feed token.
pub fn hash_calendar_feed_token(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

/// Extracts the 4-character display hint (last 4 characters of the token).
pub fn calendar_token_hint(token: &str) -> String {
    token
        .chars()
        .rev()
        .take(4)
        .collect::<Vec<char>>()
        .into_iter()
        .rev()
        .collect()
}

/// Validates exact 43-char base64url token shape (`^[A-Za-z0-9_-]{43}$`).
pub fn is_valid_calendar_token_shape(token: &str) -> bool {
    OnCallCalendarFeedRateLimit::is_valid_feed_token(token)
}

/// Generates an 8-character random alphanumeric `ShortLink.shortId`.
pub fn generate_short_id() -> String {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let mut bytes = [0u8; 8];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    bytes
        .iter()
        .map(|b| ALPHABET[(*b as usize) % ALPHABET.len()] as char)
        .collect()
}

// ============================================================================
// Router Mounting
// ============================================================================

/// Builds all `/api` routes for `.ics` Calendar Feeds, ShortLinks, and ToolImport.
pub fn api_routes() -> Router<Arc<PlatformDomainState>> {
    Router::new()
        // -- Public .ics Capability Feeds (NO auth middleware, NO scheme redirect) --
        // Catch-all dispatch per prefix ensures typos/truncated URLs always hit the
        // constant fallback without ever logging URLs or tokens.
        .route("/on-call-calendar/user", any(calendar_feed_fallback))
        .route(
            "/on-call-calendar/user/{*rest}",
            any(public_on_call_user_dispatch),
        )
        .route("/on-call-calendar/schedule", any(calendar_feed_fallback))
        .route(
            "/on-call-calendar/schedule/{*rest}",
            any(public_on_call_schedule_dispatch),
        )
        .route("/on-call-calendar/project", any(calendar_feed_fallback))
        .route(
            "/on-call-calendar/project/{*rest}",
            any(public_on_call_project_dispatch),
        )
        .route(
            "/scheduled-maintenance-calendar/project",
            any(calendar_feed_fallback),
        )
        .route(
            "/scheduled-maintenance-calendar/project/{*rest}",
            any(public_maintenance_project_dispatch),
        )
        // -- Session Calendar Management Routes --
        .route(
            "/on-call-calendar/feed/current",
            get(on_call_user_feed_current),
        )
        .route(
            "/on-call-calendar/feed/rotate",
            post(on_call_user_feed_rotate),
        )
        .route(
            "/on-call-calendar/schedule-feed/{scheduleId}/current",
            get(on_call_schedule_feed_current),
        )
        .route(
            "/on-call-calendar/schedule-feed/{scheduleId}/publish",
            post(on_call_schedule_feed_publish),
        )
        .route(
            "/on-call-calendar/schedule-feed/{scheduleId}/rotate",
            post(on_call_schedule_feed_rotate),
        )
        .route(
            "/on-call-calendar/project-feed/current",
            get(on_call_project_feed_current),
        )
        .route(
            "/on-call-calendar/project-feed/publish",
            post(on_call_project_feed_publish),
        )
        .route(
            "/on-call-calendar/project-feed/rotate",
            post(on_call_project_feed_rotate),
        )
        .route("/on-call-calendar/my-shifts", get(on_call_my_shifts))
        .route(
            "/scheduled-maintenance-calendar/project-feed/current",
            get(maintenance_project_feed_current),
        )
        .route(
            "/scheduled-maintenance-calendar/project-feed/publish",
            post(maintenance_project_feed_publish),
        )
        .route(
            "/scheduled-maintenance-calendar/project-feed/rotate",
            post(maintenance_project_feed_rotate),
        )
        // -- ShortLinkAPI --
        .route(
            "/short-link/redirect-to-shortlink/{id}",
            get(short_link_redirect),
        )
        // -- ToolImportAPI (human-only) --
        .route("/tool-import/runs", get(tool_import_list_runs))
        .route("/tool-import/read", post(tool_import_read))
        .route("/tool-import/upload", post(tool_import_upload))
        .route("/tool-import/run/{runId}", get(tool_import_get_run))
        .route(
            "/tool-import/run/{runId}/start",
            post(tool_import_start_run),
        )
        .route(
            "/tool-import/run/{runId}/cancel",
            post(tool_import_cancel_run),
        )
}

/// Builds `StatusAPI` & `VersionAPI` routes (mounted at BOTH `/{appName}` and `/`).
pub fn ops_routes() -> Router<Arc<PlatformDomainState>> {
    Router::new()
        .route("/version", get(version_handler))
        .route("/app-name", get(app_name_handler))
        .route("/status", get(status_ok_handler))
        .route("/status/ready", get(status_ready_handler))
        .route("/status/live", get(status_live_handler))
        .route("/status/database", get(status_database_handler))
        .route("/status/global-cache", get(status_global_cache_handler))
        .route(
            "/status/analytics-database",
            get(status_analytics_database_handler),
        )
}

// ============================================================================
// Public .ics Calendar Feed Handlers
// ============================================================================

async fn calendar_feed_fallback(method: Method) -> Response {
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

async fn public_on_call_user_dispatch(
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

async fn public_on_call_schedule_dispatch(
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

async fn public_on_call_project_dispatch(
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

async fn public_maintenance_project_dispatch(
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

async fn serve_public_ics_feed(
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

    // 4. Unkeyed SHA-256 lookup (current hash or 30-day rotated grace hash)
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

    let now = state.config.now();
    let disposition = if kind == CalendarFeedKind::ScheduledMaintenanceProject {
        "inline; filename=\"oneuptime-maintenance.ics\""
    } else {
        "inline; filename=\"oneuptime-on-call.ics\""
    };
    let prod_id = if kind == CalendarFeedKind::ScheduledMaintenanceProject {
        "-//OneUptime//Scheduled Maintenance Calendar Feed//EN"
    } else {
        "-//OneUptime//On-Call Calendar Feed//EN"
    };

    // 5. Previous rotated token grace check
    if matched_previous {
        let within_grace = feed.previous_token_expires_at.is_some_and(|exp| now < exp);
        if !within_grace {
            return PlatformError::NotFound("Not found.".to_string()).into_response();
        }
        return send_empty_calendar(
            &feed,
            prod_id,
            disposition,
            "This calendar link was rotated. Subscribe to the new link from OneUptime to resume updates.",
            headers,
            method == Method::HEAD,
        );
    }

    // 6. Empty-calendar 200 cases (disabled, plan, removed member)
    if !feed.is_enabled {
        return send_empty_calendar(
            &feed,
            prod_id,
            disposition,
            "This calendar feed is currently disabled in OneUptime.",
            headers,
            method == Method::HEAD,
        );
    }
    if !feed.plan_enabled {
        return send_empty_calendar(
            &feed,
            prod_id,
            disposition,
            "Calendar feeds are not included in this project's current plan.",
            headers,
            method == Method::HEAD,
        );
    }
    if kind == CalendarFeedKind::OnCallUser && !feed.owner_is_project_member {
        return send_empty_calendar(
            &feed,
            prod_id,
            disposition,
            "This personal calendar feed owner is no longer a member of this project.",
            headers,
            method == Method::HEAD,
        );
    }

    // 7. What the feed is rendered from, read on every fetch before any cache is
    // (`OnCallCalendarFeedRenderer.resolveContext`): its schedules and their versions. A
    // read that fails is an error: without it, no kept body can be told apart from one
    // showing a schedule the feed no longer shows.
    let is_head = method == Method::HEAD;
    let window = feed_window(&feed, now);
    let schedules = match state
        .store
        .list_calendar_feed_schedules(&feed, schedule_filter, window.start, window.end)
        .await
    {
        Ok(schedules) => schedules,
        Err(err) => return err.into_response(),
    };
    let keys = FeedCacheKeys::new(
        &feed,
        &hash,
        schedule_filter,
        window.past_days,
        window.future_days,
        &schedules,
        now,
    );

    // 8. An on-call feed rendered in the last 300 s is served that render, neither rendered
    // again nor timed as a render (`OnCallCalendarFeedCache.getBody`).
    let is_on_call = kind != CalendarFeedKind::ScheduledMaintenanceProject;
    if is_on_call {
        if let Some(kept) = state.calendar_feed_cache.body(&keys.body).await {
            record_fetch(state, &feed, headers, now, kept.truncated).await;
            return build_ics_http_response(
                &kept.body,
                &kept.etag,
                kept.last_modified,
                disposition,
                None,
                headers,
                is_head,
            );
        }
    }

    // 9. Render concurrency cap (`RENDER_CONCURRENCY = 4`) + stale-while-error fallback
    let Ok(_permit) = state.calendar_render_semaphore.try_acquire() else {
        return stale_or_503(state, &feed, &keys, disposition, is_head, headers, now).await;
    };

    // An on-call feed's render is timed for whoever runs OneUptime, from here to its body.
    let render_started = std::time::Instant::now();
    if feed.simulate_render_delay_ms > 0 {
        tokio::time::sleep(std::time::Duration::from_millis(
            feed.simulate_render_delay_ms,
        ))
        .await;
    }

    if feed.simulate_render_error {
        return stale_or_503(state, &feed, &keys, disposition, is_head, headers, now).await;
    }

    // 10. Build events inside UTC-midnight window with MAX_EVENTS = 5000 auto-shrinking
    // A store that cannot be read fails the render, as a render that throws does.
    let Ok((events, truncated)) =
        build_feed_events(state, &feed, now, &window, schedule_filter, &schedules).await
    else {
        return stale_or_503(state, &feed, &keys, disposition, is_head, headers, now).await;
    };

    let meta = ICalendarMeta {
        product_id: prod_id.to_string(),
        name: Some(feed.calendar_name.clone()),
        display_name: Some(feed.calendar_name.clone()),
        description: Some(format!(
            "OneUptime calendar feed for {}",
            feed.calendar_name
        )),
        timezone: None,
        refresh_interval: Some(feed.refresh_interval.clone()),
        last_modified: Some(feed.last_modified),
    };

    let Ok(body) = serialize_icalendar(&meta, &events) else {
        return stale_or_503(state, &feed, &keys, disposition, is_head, headers, now).await;
    };

    // How long an on-call feed took to build on a cache miss, and how many events it holds
    // (`OnCallCalendarFeedRenderer.recordMetrics`).
    let on_call_feed = match kind {
        CalendarFeedKind::OnCallUser => Some("user"),
        CalendarFeedKind::OnCallSchedule => Some("schedule"),
        CalendarFeedKind::OnCallProject => Some("project"),
        CalendarFeedKind::ScheduledMaintenanceProject => None,
    };
    if let Some(feed_kind) = on_call_feed {
        ou_runtime::app_metrics::notification::record_calendar_render(
            feed_kind,
            render_started.elapsed(),
            events.len(),
        );
    }

    // 11. Kept for the next 300 s of polls and as the last good body (`setBody`, `setLastGood`).
    let rendered = CachedCalendarBody {
        etag: compute_strong_etag(&body),
        body,
        last_modified: feed.last_modified,
        truncated,
    };
    if is_on_call {
        state
            .calendar_feed_cache
            .keep_body(&keys.body, &rendered)
            .await;
    }
    state
        .calendar_feed_cache
        .keep_last_good(&keys.last_good, &rendered)
        .await;

    record_fetch(state, &feed, headers, now, truncated).await;

    build_ics_http_response(
        &rendered.body,
        &rendered.etag,
        rendered.last_modified,
        disposition,
        None,
        headers,
        is_head,
    )
}

/// What a fetch that was served tells the feed's settings (`recordFetch`): one more fetch,
/// when, by what, and whether what it was served left events out. The calendar is sent
/// whether or not this could be written.
async fn record_fetch(
    state: &PlatformDomainState,
    feed: &CalendarFeedRecord,
    headers: &HeaderMap,
    now: DateTime<Utc>,
    truncated: bool,
) {
    let mut fetched = feed.clone();
    fetched.fetch_count = fetched.fetch_count.saturating_add(1);
    fetched.last_fetched_at = Some(now);
    fetched.last_fetched_client = headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .map(|ua| ua.chars().take(120).collect());
    fetched.last_render_truncated = truncated;
    if let Err(err) = state.store.record_calendar_feed_fetch(&fetched).await {
        tracing::warn!(%err, feed_id = %feed.id, "could not record a calendar feed's fetch");
    }
}

/// An on-call feed's days and the instants it runs between
/// (`CalendarFeedWindow.computeFeedWindow`).
struct FeedWindow {
    past_days: u32,
    future_days: u32,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
}

/// From midnight (UTC) `past_days` ago to the end of the `future_days`-th day after today,
/// each clamped as `CalendarFeedWindow` clamps it.
fn feed_window(feed: &CalendarFeedRecord, now: DateTime<Utc>) -> FeedWindow {
    let past_days = feed.past_days.min(MAX_ON_CALL_PAST_DAYS);
    let future_days = feed
        .future_days
        .clamp(MIN_ON_CALL_FUTURE_DAYS, MAX_ON_CALL_FUTURE_DAYS);
    let midnight = now.date_naive().and_time(chrono::NaiveTime::MIN).and_utc();
    FeedWindow {
        past_days,
        future_days,
        start: midnight - Duration::days(i64::from(past_days)),
        end: midnight + Duration::days(i64::from(future_days) + 1),
    }
}

/// The feed's events: a maintenance feed's maintenance, an on-call feed's shifts on the
/// `schedules` it is rendered from - and on no other schedule, so that a body kept as the
/// last good one under those schedules holds nothing of any other.
async fn build_feed_events(
    state: &PlatformDomainState,
    feed: &CalendarFeedRecord,
    now: DateTime<Utc>,
    window: &FeedWindow,
    schedule_filter: Option<&str>,
    schedules: &[CalendarFeedSchedule],
) -> StoreResult<(Vec<ICalendarEvent>, bool)> {
    if feed.kind == CalendarFeedKind::ScheduledMaintenanceProject {
        let midnight = now.date_naive().and_time(chrono::NaiveTime::MIN).and_utc();
        let win_start = midnight - Duration::days(90);
        let win_end = midnight + Duration::days(365);
        let mut items: Vec<ICalendarEvent> = state
            .store
            .list_scheduled_maintenances(&feed.project_id)
            .await?
            .into_iter()
            .filter(|m| m.ends_at > win_start && m.starts_at < win_end && m.ends_at > m.starts_at)
            .map(|m| ICalendarEvent {
                uid: format!("maintenance-{}@oneuptime", m.id),
                dt_stamp: feed.last_modified,
                start: m.starts_at,
                end: m.ends_at,
                summary: m.title,
                description: (!m.description.is_empty()).then_some(m.description),
                location: None,
                url: None,
                last_modified: Some(m.updated_at),
                sequence: None,
                status: Some("CONFIRMED"),
                transparency: Some("OPAQUE"),
                categories: vec!["Scheduled Maintenance".to_string()],
            })
            .collect();
        items.sort_by_key(|e| (e.start, e.uid.clone()));
        let truncated = items.len() > CALENDAR_MAX_EVENTS;
        items.truncate(CALENDAR_MAX_EVENTS);
        return Ok((items, truncated));
    }

    let (win_start, win_end) = (window.start, window.end);
    let effective_schedule = schedule_filter.or(feed.schedule_id.as_deref());
    let effective_user = if feed.kind == CalendarFeedKind::OnCallUser {
        feed.user_id.as_deref()
    } else {
        None
    };

    let rendered_from: HashSet<&str> = schedules.iter().map(|s| s.id.as_str()).collect();
    let mut shifts = state
        .store
        .list_calendar_shifts(&feed.project_id, effective_user, effective_schedule)
        .await?;
    // A time log outlives its person's place on the schedule: one of a schedule the feed is
    // not rendered from is not shown (`resolveContext` renders its schedules alone).
    shifts.retain(|s| rendered_from.contains(s.schedule_id.as_str()));
    // MaterializedShiftUtil.sortByStart: by start, then schedule, then shift.
    shifts
        .sort_by(|a, b| (a.start, &a.schedule_id, &a.uid).cmp(&(b.start, &b.schedule_id, &b.uid)));

    let in_window: Vec<ICalendarEvent> = shifts
        .iter()
        .filter(|s| s.end > win_start && s.start < win_end && s.end > s.start)
        .map(|s| ICalendarEvent {
            uid: s.uid.clone(),
            dt_stamp: feed.last_modified,
            start: s.start,
            end: s.end,
            summary: s.summary.clone(),
            description: s.description.clone(),
            location: None,
            url: s.url.clone(),
            last_modified: Some(s.last_modified),
            sequence: None,
            status: Some("CONFIRMED"),
            transparency: Some("TRANSPARENT"),
            categories: vec!["On-Call".to_string()],
        })
        .collect();
    Ok(shrink_window_to_fit(in_window, win_start))
}

/// `OnCallCalendarFeedUtil.shrinkWindowToFit`: past `CALENDAR_MAX_EVENTS`,
/// the feed ends at midnight (UTC) of the day of the first event that does
/// not fit, or at that event's start when that midnight is not after the
/// feed's start. `events` are sorted by start, so at most
/// `CALENDAR_MAX_EVENTS` start before it (Node's slice to the maximum
/// after the cut never takes anything off).
fn shrink_window_to_fit(
    events: Vec<ICalendarEvent>,
    feed_start: DateTime<Utc>,
) -> (Vec<ICalendarEvent>, bool) {
    let Some(first_excluded) = events.get(CALENDAR_MAX_EVENTS).map(|e| e.start) else {
        return (events, false);
    };
    let day_start = first_excluded
        .date_naive()
        .and_time(chrono::NaiveTime::MIN)
        .and_utc();
    let feed_end = if day_start <= feed_start {
        first_excluded
    } else {
        day_start
    };
    let kept = events.into_iter().filter(|e| e.start < feed_end).collect();
    (kept, true)
}

fn send_empty_calendar(
    feed: &CalendarFeedRecord,
    prod_id: &str,
    disposition: &'static str,
    reason: &str,
    req_headers: &HeaderMap,
    is_head: bool,
) -> Response {
    let meta = ICalendarMeta {
        product_id: prod_id.to_string(),
        name: Some(feed.calendar_name.clone()),
        display_name: Some(feed.calendar_name.clone()),
        description: Some(reason.to_string()),
        timezone: None,
        refresh_interval: Some(feed.refresh_interval.clone()),
        last_modified: Some(feed.last_modified),
    };
    let body = serialize_icalendar(&meta, &[]).unwrap_or_else(|_| {
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nCALSCALE:GREGORIAN\r\nEND:VCALENDAR\r\n".to_string()
    });
    let etag = compute_strong_etag(&body);
    build_ics_http_response(
        &body,
        &etag,
        feed.last_modified,
        disposition,
        None,
        req_headers,
        is_head,
    )
}

/// A render that failed or found no slot: the last good body kept under the feed and the
/// schedules it is rendered from now, flagged stale, else 503
/// (`OnCallCalendarFeedRenderer.fallBackToLastGood`). A stale body served is a fetch all the
/// same, recorded as shortened (`recordFetch`).
async fn stale_or_503(
    state: &PlatformDomainState,
    feed: &CalendarFeedRecord,
    keys: &FeedCacheKeys,
    disposition: &'static str,
    is_head: bool,
    req_headers: &HeaderMap,
    now: DateTime<Utc>,
) -> Response {
    if let Some(kept) = state.calendar_feed_cache.last_good(&keys.last_good).await {
        record_fetch(state, feed, req_headers, now, true).await;
        return build_ics_http_response(
            &kept.body,
            &kept.etag,
            kept.last_modified,
            disposition,
            Some(STALE_WARNING_HEADER),
            req_headers,
            is_head,
        );
    }
    PlatformError::ServiceUnavailable {
        message: "The calendar feed cannot be rendered right now. Please try again later."
            .to_string(),
        retry_after_secs: Some(60),
    }
    .into_response()
}

fn compute_strong_etag(body: &str) -> String {
    let digest = hex::encode(Sha256::digest(body.as_bytes()));
    format!("\"{}\"", &digest[..32])
}

/// `Response.sendCalendarResponse`'s headers, with a 304 for a matching `If-None-Match`.
fn build_ics_http_response(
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
            (
                header::LAST_MODIFIED,
                last_modified
                    .format("%a, %d %b %Y %H:%M:%S GMT")
                    .to_string(),
            ),
        ],
        warning.map(|w| [(header::WARNING, HeaderValue::from_static(w))]),
    );

    let inm_match = req_headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|raw| {
            raw.trim() == "*"
                || raw
                    .split(',')
                    .any(|tag| tag.trim().trim_start_matches("W/") == etag)
        });
    if inm_match {
        return (StatusCode::NOT_MODIFIED, headers, ()).into_response();
    }
    if is_head {
        return (StatusCode::OK, headers, ()).into_response();
    }
    (StatusCode::OK, headers, body.to_string()).into_response()
}

// ============================================================================
// Session Calendar Feed Management Routes
// ============================================================================

fn build_feed_status_json(
    state: &PlatformDomainState,
    feed: Option<&CalendarFeedRecord>,
    kind: CalendarFeedKind,
) -> Value {
    let Some(f) = feed else {
        return json!({
            "exists": false,
            "feedId": Value::Null,
            "isEnabled": false,
            "needsRegeneration": false,
            "tokenHint": Value::Null,
            "urls": Value::Null,
        });
    };
    let decrypted = ou_crypto::decrypt_strict(&f.encrypted_token, &state.config.encryption_secret);
    let needs_regeneration = decrypted.is_none();
    let urls = decrypted.map(|tok| {
        let base = format!(
            "{}://{}/api",
            state.config.http_protocol.trim_end_matches("://"),
            state.config.host
        );
        let path = match kind {
            CalendarFeedKind::OnCallUser => {
                format!("{base}/on-call-calendar/user/{tok}/shifts.ics")
            }
            CalendarFeedKind::OnCallSchedule => {
                format!("{base}/on-call-calendar/schedule/{tok}/schedule.ics")
            }
            CalendarFeedKind::OnCallProject => {
                format!("{base}/on-call-calendar/project/{tok}/project.ics")
            }
            CalendarFeedKind::ScheduledMaintenanceProject => {
                format!("{base}/scheduled-maintenance-calendar/project/{tok}/maintenance.ics")
            }
        };
        json!({ "https": path })
    });
    json!({
        "exists": true,
        "feedId": f.id,
        "isEnabled": f.is_enabled,
        "needsRegeneration": needs_regeneration,
        "tokenHint": f.token_hint,
        "rotatedAt": f.rotated_at.to_rfc3339(),
        "previousTokenExpiresAt": f.previous_token_expires_at.map(|d| d.to_rfc3339()),
        "lastFetchedAt": f.last_fetched_at.map(|d| d.to_rfc3339()),
        "lastFetchedClient": f.last_fetched_client,
        "fetchCount": f.fetch_count,
        "lastRenderTruncated": f.last_render_truncated,
        "settings": {
            "pastDays": f.past_days,
            "futureDays": f.future_days,
        },
        "urls": urls,
    })
}

async fn rotate_or_mint_feed(
    state: &PlatformDomainState,
    kind: CalendarFeedKind,
    project_id: &str,
    user_id: Option<&str>,
    schedule_id: Option<&str>,
    calendar_name: &str,
) -> StoreResult<CalendarFeedRecord> {
    let now = state.config.now();
    let plaintext = mint_calendar_feed_token();
    let new_hash = hash_calendar_feed_token(&plaintext);
    let hint = calendar_token_hint(&plaintext);
    let encrypted = ou_crypto::encrypt(&plaintext, &state.config.encryption_secret);

    let feed = if let Some(mut existing) = state
        .store
        .find_calendar_feed_by_scope(kind, project_id, user_id, schedule_id)
        .await?
    {
        existing.previous_token_hash = Some(existing.token_hash.clone());
        existing.previous_token_expires_at = Some(now + Duration::days(PREVIOUS_TOKEN_GRACE_DAYS));
        existing.token_hash = new_hash;
        existing.token_hint = hint;
        existing.encrypted_token = encrypted;
        existing.rotated_at = now;
        existing.is_enabled = true;
        existing
    } else {
        CalendarFeedRecord {
            id: Uuid::new_v4().to_string(),
            kind,
            project_id: project_id.to_string(),
            user_id: user_id.map(ToString::to_string),
            schedule_id: schedule_id.map(ToString::to_string),
            calendar_name: calendar_name.to_string(),
            is_enabled: true,
            plan_enabled: true,
            owner_is_project_member: true,
            include_covering_shifts: true,
            encrypted_token: encrypted,
            token_hash: new_hash,
            token_hint: hint,
            rotated_at: now,
            previous_token_hash: None,
            previous_token_expires_at: None,
            past_days: DEFAULT_ON_CALL_PAST_DAYS,
            future_days: DEFAULT_ON_CALL_FUTURE_DAYS,
            refresh_interval: "PT1H".to_string(),
            last_modified: now,
            fetch_count: 0,
            last_fetched_at: None,
            last_fetched_client: None,
            last_render_truncated: false,
            simulate_render_error: false,
            simulate_render_delay_ms: 0,
        }
    };
    state.store.upsert_calendar_feed(feed.clone()).await?;
    Ok(feed)
}

async fn on_call_user_feed_current(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, user_id, project_id) = assert_authenticated_project_member(&headers)?;
    assert_on_plan(&state.config, headers.props()?, PlanType::Growth)?;
    let existing = state
        .store
        .find_calendar_feed_by_scope(
            CalendarFeedKind::OnCallUser,
            &project_id,
            Some(&user_id),
            None,
        )
        .await?;
    Ok(Json(build_feed_status_json(
        &state,
        existing.as_ref(),
        CalendarFeedKind::OnCallUser,
    )))
}

async fn on_call_user_feed_rotate(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Result<Json<Value>, PlatformError> {
    let (principal, user_id, project_id) = assert_authenticated_project_member(&headers)?;
    state.assert_product_is_on(ProductKey::OnCall).await?;
    assert_can_write(&principal)?;
    assert_on_plan(&state.config, headers.props()?, PlanType::Growth)?;
    let feed = rotate_or_mint_feed(
        &state,
        CalendarFeedKind::OnCallUser,
        &project_id,
        Some(&user_id),
        None,
        "My On-Call Shifts",
    )
    .await?;
    Ok(Json(build_feed_status_json(
        &state,
        Some(&feed),
        CalendarFeedKind::OnCallUser,
    )))
}

async fn on_call_schedule_feed_current(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(schedule_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, _user_id, project_id) = assert_authenticated_project_member(&headers)?;
    assert_on_plan(&state.config, headers.props()?, PlanType::Growth)?;
    let existing = state
        .store
        .find_calendar_feed_by_scope(
            CalendarFeedKind::OnCallSchedule,
            &project_id,
            None,
            Some(&schedule_id),
        )
        .await?;
    Ok(Json(build_feed_status_json(
        &state,
        existing.as_ref(),
        CalendarFeedKind::OnCallSchedule,
    )))
}

async fn on_call_schedule_feed_publish(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(schedule_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    on_call_schedule_feed_rotate(State(state), headers, Path(schedule_id)).await
}

async fn on_call_schedule_feed_rotate(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(schedule_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, _user_id, project_id) = assert_authenticated_project_member(&headers)?;
    state.assert_product_is_on(ProductKey::OnCall).await?;
    assert_can_write(&principal)?;
    assert_on_plan(&state.config, headers.props()?, PlanType::Growth)?;
    let feed = rotate_or_mint_feed(
        &state,
        CalendarFeedKind::OnCallSchedule,
        &project_id,
        None,
        Some(&schedule_id),
        &format!("On-Call Schedule {schedule_id}"),
    )
    .await?;
    Ok(Json(build_feed_status_json(
        &state,
        Some(&feed),
        CalendarFeedKind::OnCallSchedule,
    )))
}

async fn on_call_project_feed_current(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Result<Json<Value>, PlatformError> {
    let (principal, _user_id, project_id) = assert_authenticated_project_member(&headers)?;
    assert_on_plan(&state.config, headers.props()?, PlanType::Growth)?;
    if !principal.reads_every_record_of("OnCallDutyPolicySchedule") {
        return Ok(Json(json!({
            "exists": false,
            "refusedReason": "You can see only some of this project's on-call schedules, so its calendar link, which shows every schedule, is not yours to use. Ask a Project Admin for access to every schedule."
        })));
    }
    let existing = state
        .store
        .find_calendar_feed_by_scope(CalendarFeedKind::OnCallProject, &project_id, None, None)
        .await?;
    Ok(Json(build_feed_status_json(
        &state,
        existing.as_ref(),
        CalendarFeedKind::OnCallProject,
    )))
}

async fn on_call_project_feed_publish(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Result<Json<Value>, PlatformError> {
    on_call_project_feed_rotate(State(state), headers).await
}

async fn on_call_project_feed_rotate(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Result<Json<Value>, PlatformError> {
    let (principal, _user_id, project_id) = assert_authenticated_project_member(&headers)?;
    state.assert_product_is_on(ProductKey::OnCall).await?;
    assert_can_write(&principal)?;
    assert_on_plan(&state.config, headers.props()?, PlanType::Growth)?;
    if !principal.reads_every_record_of("OnCallDutyPolicySchedule") {
        return Err(PlatformError::BadData(
            "You can see only some of this project's on-call schedules, so its calendar link is not yours to publish or rotate.".to_string(),
        ));
    }
    let feed = rotate_or_mint_feed(
        &state,
        CalendarFeedKind::OnCallProject,
        &project_id,
        None,
        None,
        "Project On-Call Calendar",
    )
    .await?;
    Ok(Json(build_feed_status_json(
        &state,
        Some(&feed),
        CalendarFeedKind::OnCallProject,
    )))
}

async fn on_call_my_shifts(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, user_id, project_id) = assert_authenticated_project_member(&headers)?;
    let shifts = state
        .store
        .list_calendar_shifts(&project_id, Some(&user_id), None)
        .await?;
    Ok(Json(json!({
        "shifts": shifts,
        "truncated": false,
        "generatedAt": state.config.now().to_rfc3339(),
    })))
}

async fn maintenance_project_feed_current(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Result<Json<Value>, PlatformError> {
    let (principal, _user_id, project_id) = assert_authenticated_project_member(&headers)?;
    if !principal.reads_every_record_of("ScheduledMaintenance") {
        return Ok(Json(json!({
            "exists": false,
            "refusedReason": "You can see only some of this project's scheduled maintenances, so its project-wide calendar link is not yours to use."
        })));
    }
    let existing = state
        .store
        .find_calendar_feed_by_scope(
            CalendarFeedKind::ScheduledMaintenanceProject,
            &project_id,
            None,
            None,
        )
        .await?;
    Ok(Json(build_feed_status_json(
        &state,
        existing.as_ref(),
        CalendarFeedKind::ScheduledMaintenanceProject,
    )))
}

async fn maintenance_project_feed_publish(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Result<Json<Value>, PlatformError> {
    maintenance_project_feed_rotate(State(state), headers).await
}

async fn maintenance_project_feed_rotate(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Result<Json<Value>, PlatformError> {
    let (principal, _user_id, project_id) = assert_authenticated_project_member(&headers)?;
    state
        .assert_product_is_on(ProductKey::ScheduledMaintenance)
        .await?;
    assert_can_write(&principal)?;
    if !principal.reads_every_record_of("ScheduledMaintenance") {
        return Err(PlatformError::BadData(
            "You must be able to read every scheduled maintenance in the project to manage its calendar link.".to_string(),
        ));
    }
    let feed = rotate_or_mint_feed(
        &state,
        CalendarFeedKind::ScheduledMaintenanceProject,
        &project_id,
        None,
        None,
        "Project Scheduled Maintenance",
    )
    .await?;
    Ok(Json(build_feed_status_json(
        &state,
        Some(&feed),
        CalendarFeedKind::ScheduledMaintenanceProject,
    )))
}

// ============================================================================
// ShortLinkAPI
// ============================================================================

async fn short_link_redirect(
    State(state): State<Arc<PlatformDomainState>>,
    Path(id): Path<String>,
) -> Result<Response, PlatformError> {
    // The id as the path gives it. (Node also answers "id is required" for an
    // empty one, which neither router lets through: `{id}` matches no empty segment.)
    if id == "status" {
        return Ok((StatusCode::OK, Json(json!({ "status": "ok" }))).into_response());
    }

    let Some(link) = state.store.find_short_link(&id).await? else {
        return Err(PlatformError::BadData(
            "This URL is invalid or expired".to_string(),
        ));
    };

    let now = state.config.now();
    if state.config.is_billing_enabled
        && (now - link.created_at) > Duration::days(SHORT_LINK_BILLING_TTL_DAYS)
    {
        state.store.delete_short_link(&id).await?;
        return Err(PlatformError::BadData(
            "This URL is invalid or expired".to_string(),
        ));
    }

    let target = link.link.trim();
    if target.is_empty() {
        return Err(PlatformError::BadData(
            "This URL is invalid or expired".to_string(),
        ));
    }

    // Response.redirect: Express's 302, its Location written through encodeurl.
    // (The "Found. Redirecting to ..." body Express adds is left out: clients
    // follow the Location.)
    Ok((StatusCode::FOUND, [(header::LOCATION, encode_url(target))]).into_response())
}

/// encodeurl 2 (Express's `res.location`): percent-encodes, as `encodeURI`
/// would, every character that may not stand in a URL and every `%` that
/// does not start an escape, keeping the escapes already there.
fn encode_url(url: &str) -> String {
    let chars: Vec<char> = url.chars().collect();
    let mut out = String::with_capacity(url.len());
    let mut at = 0;
    while let Some(&c) = chars.get(at) {
        // How many characters from here encodeurl encodes: a `%` takes the
        // characters showing it starts no escape with it.
        let encoded = if c == '%' {
            match (chars.get(at + 1), chars.get(at + 2)) {
                (None, _) => 1,
                (Some(first), _) if !first.is_ascii_hexdigit() => 2,
                (Some(_), Some(second)) if !second.is_ascii_hexdigit() => 3,
                _ => 0,
            }
        } else {
            usize::from(!is_url_char(c))
        };
        if encoded == 0 {
            out.push(c);
            at += 1;
        } else {
            for &e in chars.iter().skip(at).take(encoded) {
                push_encode_uri(&mut out, e);
            }
            at += encoded;
        }
    }
    out
}

/// What encodeurl leaves as it is: `!`, `#` to `;`, `=`, `?` to `_`, `a` to `z`, `|`, `~`.
fn is_url_char(c: char) -> bool {
    matches!(c, '\x21' | '\x23'..='\x3B' | '\x3D' | '\x3F'..='\x5F' | '\x61'..='\x7A' | '\x7C' | '\x7E')
}

/// `encodeURI` of one character.
fn push_encode_uri(out: &mut String, c: char) {
    if c.is_ascii_alphanumeric() || "-_.!~*'();,/?:@&=+$#".contains(c) {
        out.push(c);
    } else {
        let mut utf8 = [0u8; 4];
        for byte in c.encode_utf8(&mut utf8).bytes() {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
}

// ============================================================================
// ToolImportAPI
// ============================================================================
//
// The routes only check and queue: a read and an import run on a worker
// (`crate::tool_import::runs`). They answer what the Dashboard reads: a read
// or an upload `{ runId }`, a run `{ run, plan?, report? }`.

fn tool_import_error(error: ou_db_pg::DbError) -> PlatformError {
    use ou_db_pg::DbError;
    match error {
        DbError::BadData(message)
        | DbError::NameTaken { message, .. }
        | DbError::ValueTaken { message, .. }
        | DbError::ReauthenticationRequired { message, .. }
        | DbError::Conflict(message) => PlatformError::BadData(message),
        DbError::NotAuthenticated(message) => PlatformError::NotAuthenticated(message),
        DbError::NotAuthorized(message)
        | DbError::Forbidden(message)
        | DbError::PaymentRequired(message)
        | DbError::SsoRequired(message) => PlatformError::NotAuthorized(message),
        DbError::NotFound(message) | DbError::TenantNotFound(message) => {
            PlatformError::NotFound(message)
        }
        DbError::TooManyRequests(message)
        | DbError::Database(message)
        | DbError::ServiceUnavailable(message)
        | DbError::QueryTimeout(message) => PlatformError::Internal(message),
    }
}

/// The project's database: an import is kept there, and refused without it.
fn tool_import_pool(state: &PlatformDomainState) -> Result<sqlx::PgPool, PlatformError> {
    state.store.pg_pool().cloned().ok_or_else(|| {
        PlatformError::BadData(
            "Importing from other tools needs the server's database, which this server does not have."
                .to_string(),
        )
    })
}

fn tool_import_settings(state: &PlatformDomainState) -> crate::tool_import::runs::RunSettings {
    crate::tool_import::runs::RunSettings {
        encryption_secret: state.config.encryption_secret.clone(),
        previous_encryption_secret: state.config.previous_encryption_secret.clone(),
        billing_enabled: state.config.is_billing_enabled,
        subscription_plans: state.config.subscription_plans.clone(),
        free_plan_active_monitor_limit: state.config.free_plan_active_monitor_limit,
        blocks_private_addresses: state.config.blocks_private_addresses,
    }
}

/// The tool `body` names, and whether the caller may create anything it
/// brings over (`ToolImportAPIAccess.assertCanImportAnything`).
fn assert_tool_import_allowed(
    principal: &crate::state::CallerPrincipal,
    body: &Value,
) -> Result<(), PlatformError> {
    let source = crate::tool_import::runs::requested_source(body).map_err(tool_import_error)?;
    if principal.is_owner_or_admin() {
        return Ok(());
    }
    crate::tool_import::runs::assert_can_import_anything(source, |table| {
        principal.may(table, DatabaseRequestType::Create)
    })
    .map_err(tool_import_error)
}

fn tool_import_rbac(state: &PlatformDomainState) -> ou_db_pg::RbacEngine {
    ou_db_pg::RbacEngine::new().with_billing_enabled(state.config.is_billing_enabled)
}

async fn tool_import_list_runs(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Result<Json<Value>, PlatformError> {
    let (principal, user_id, project_id) = assert_authenticated_project_member(&headers)?;
    let pool = tool_import_pool(&state)?;
    crate::tool_import::runs::list_runs(
        &pool,
        &project_id,
        &user_id,
        principal.is_owner_or_admin(),
        state.config.now(),
    )
    .await
    .map(Json)
    .map_err(tool_import_error)
}

async fn tool_import_read(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, user_id, project_id) = assert_authenticated_project_member(&headers)?;
    assert_can_write(&principal)?;
    assert_tool_import_allowed(&principal, &body)?;
    crate::tool_import::runs::check_read_request(&body, &tool_import_settings(&state))
        .map_err(tool_import_error)?;
    let pool = tool_import_pool(&state)?;
    let run_id = crate::tool_import::runs::start_read(
        &pool,
        &tool_import_settings(&state),
        &project_id,
        &user_id,
        &body,
        state.config.now(),
    )
    .await
    .map_err(tool_import_error)?;
    Ok(Json(json!({ "runId": run_id })))
}

async fn tool_import_upload(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, user_id, project_id) = assert_authenticated_project_member(&headers)?;
    assert_can_write(&principal)?;
    assert_tool_import_allowed(&principal, &body)?;
    // The file is read before anything is kept, and never stored itself.
    let now = state.config.now();
    let (source, snapshot) =
        crate::tool_import::runs::read_upload(&body, now).map_err(tool_import_error)?;
    let pool = tool_import_pool(&state)?;
    let run_id =
        crate::tool_import::runs::keep_upload(&pool, &project_id, &user_id, source, &snapshot, now)
            .await
            .map_err(tool_import_error)?;
    Ok(Json(json!({ "runId": run_id })))
}

async fn tool_import_get_run(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(run_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, user_id, project_id) = assert_authenticated_project_member(&headers)?;
    let pool = tool_import_pool(&state)?;
    let props = headers.props()?.clone();
    crate::tool_import::runs::get_run(
        &pool,
        &tool_import_rbac(&state),
        &tool_import_settings(&state),
        &props,
        &project_id,
        &user_id,
        principal.is_owner_or_admin(),
        run_id.trim(),
        state.config.now(),
    )
    .await
    .map(Json)
    .map_err(tool_import_error)
}

async fn tool_import_start_run(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(run_id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, user_id, project_id) = assert_authenticated_project_member(&headers)?;
    assert_can_write(&principal)?;
    let pool = tool_import_pool(&state)?;
    crate::tool_import::runs::start_import(
        &pool,
        &project_id,
        &user_id,
        run_id.trim(),
        &body,
        state.config.now(),
    )
    .await
    .map_err(tool_import_error)?;
    Ok(Json(json!({ "started": true })))
}

async fn tool_import_cancel_run(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(run_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, user_id, project_id) = assert_authenticated_project_member(&headers)?;
    assert_can_write(&principal)?;
    let pool = tool_import_pool(&state)?;
    crate::tool_import::runs::cancel(
        &pool,
        &project_id,
        &user_id,
        run_id.trim(),
        state.config.now(),
    )
    .await
    .map_err(tool_import_error)?;
    Ok(Json(json!({ "cancelled": true })))
}

// ============================================================================
// StatusAPI & VersionAPI (5s TTL Cache + Single-Flight + 3500ms Ready Timeout)
// ============================================================================

async fn version_handler(State(state): State<Arc<PlatformDomainState>>) -> Json<Value> {
    Json(json!({
        "version": state.config.app_version,
        "commit": state.config.git_sha,
    }))
}

async fn app_name_handler(State(state): State<Arc<PlatformDomainState>>) -> Json<Value> {
    Json(json!({ "app": state.config.app_name }))
}

async fn status_ok_handler() -> Json<Value> {
    Json(json!({ "status": "ok" }))
}

/// A status check's probe: `Ok`, or the status and message it fails with.
type HealthCheckProbe = Pin<Box<dyn Future<Output = Result<(), (u16, String)>> + Send>>;

/// StatusAPI.runCachedCheck: a check that ran in the last TTL answers from
/// the cache; otherwise callers share the one check in flight.
async fn run_cached_health_check(
    state: &Arc<PlatformDomainState>,
    check_name: &'static str,
    default_error_msg: &str,
    probe: HealthCheckProbe,
) -> Result<Json<Value>, PlatformError> {
    let now = state.config.now();
    let mut flight = {
        let mut coord = state.health_coordinator.lock().await;
        if let Some(cached) = coord.get_cached(check_name, now) {
            return outcome_to_response(cached, default_error_msg);
        }
        match coord.join_or_start(check_name) {
            Err(running) => running,
            Ok(tx) => {
                let rx = tx.subscribe();
                // As Node's in-flight promise, the check runs to its end even when
                // the request that started it goes away, so those that joined it
                // get its answer and the next check can start.
                tokio::spawn(finish_health_check(
                    Arc::clone(state),
                    check_name,
                    probe,
                    tx,
                ));
                rx
            }
        }
    };
    let outcome = flight
        .wait_for(Option::is_some)
        .await
        .ok()
        .and_then(|answered| answered.clone())
        .unwrap_or(CachedHealthOutcome::Err {
            status: 500,
            message: default_error_msg.to_string(),
        });
    outcome_to_response(outcome, default_error_msg)
}

/// Runs a check, caches its outcome (not readiness during shutdown) and
/// gives it to everyone waiting on it.
async fn finish_health_check(
    state: Arc<PlatformDomainState>,
    check_name: &'static str,
    probe: HealthCheckProbe,
    answer: watch::Sender<Option<CachedHealthOutcome>>,
) {
    let outcome = match probe.await {
        Ok(()) => {
            if check_name == "ready" && state.config.is_shutting_down() {
                CachedHealthOutcome::Err {
                    status: 503,
                    message: "Server is shutting down.".to_string(),
                }
            } else {
                CachedHealthOutcome::Ok
            }
        }
        Err((status, message)) => CachedHealthOutcome::Err { status, message },
    };

    let should_cache = !(check_name == "ready" && state.config.is_shutting_down());
    let finish_now = state.config.now();
    state.health_coordinator.lock().await.finish(
        check_name,
        outcome.clone(),
        finish_now,
        state.config.health_check_cache_ttl_ms,
        should_cache,
    );
    answer.send_replace(Some(outcome));
}

fn outcome_to_response(
    outcome: CachedHealthOutcome,
    _default_error_msg: &str,
) -> Result<Json<Value>, PlatformError> {
    match outcome {
        CachedHealthOutcome::Ok => Ok(Json(json!({ "status": "ok" }))),
        CachedHealthOutcome::Err { status, message } => {
            if status == 503 {
                Err(PlatformError::ServiceUnavailable {
                    message,
                    retry_after_secs: None,
                })
            } else {
                Err(PlatformError::Internal(message))
            }
        }
    }
}

async fn status_ready_handler(
    State(state): State<Arc<PlatformDomainState>>,
) -> Result<Json<Value>, PlatformError> {
    if state.config.is_shutting_down() {
        state.health_coordinator.lock().await.invalidate("ready");
        return Err(PlatformError::ServiceUnavailable {
            message: "Server is shutting down.".to_string(),
            retry_after_secs: None,
        });
    }

    let timeout_ms = state.config.ready_check_timeout_ms.max(1);
    let probe = Arc::clone(&state.health_probe);

    run_cached_health_check(
        &state,
        "ready",
        "Server is not ready",
        Box::pin(async move {
            match tokio::time::timeout(
                std::time::Duration::from_millis(timeout_ms),
                probe.check_ready(),
            )
            .await
            {
                Ok(Ok(())) => Ok(()),
                Ok(Err(msg)) => Err((500, msg)),
                Err(_) => Err((503, "Readiness check timed out.".to_string())),
            }
        }),
    )
    .await
}

async fn status_live_handler(
    State(state): State<Arc<PlatformDomainState>>,
) -> Result<Json<Value>, PlatformError> {
    if let Some(reason) = state.config.process_liveness_error.read().clone() {
        return Err(PlatformError::Internal(format!(
            "Server is not live: {reason}."
        )));
    }

    let probe = Arc::clone(&state.health_probe);
    run_cached_health_check(
        &state,
        "live",
        "Server is not live",
        Box::pin(async move { probe.check_live().await.map_err(|msg| (500, msg)) }),
    )
    .await
}

async fn status_database_handler(
    State(state): State<Arc<PlatformDomainState>>,
) -> Result<Json<Value>, PlatformError> {
    let probe = Arc::clone(&state.health_probe);
    run_cached_health_check(
        &state,
        "database",
        "Database is not ready",
        Box::pin(async move { probe.check_database().await.map_err(|msg| (500, msg)) }),
    )
    .await
}

async fn status_global_cache_handler(
    State(state): State<Arc<PlatformDomainState>>,
) -> Result<Json<Value>, PlatformError> {
    let probe = Arc::clone(&state.health_probe);
    run_cached_health_check(
        &state,
        "global-cache",
        "Global cache is not ready",
        Box::pin(async move { probe.check_global_cache().await.map_err(|msg| (500, msg)) }),
    )
    .await
}

async fn status_analytics_database_handler(
    State(state): State<Arc<PlatformDomainState>>,
) -> Result<Json<Value>, PlatformError> {
    let probe = Arc::clone(&state.health_probe);
    run_cached_health_check(
        &state,
        "analytics-database",
        "Analytics database is not ready",
        Box::pin(async move {
            probe
                .check_analytics_database()
                .await
                .map_err(|msg| (500, msg))
        }),
    )
    .await
}

// Re-export ShortLinkRecord helper convenience
/// Helper to build a new `ShortLinkRecord` with a freshly minted 8-char `short_id`.
pub fn new_short_link_record(
    link: impl Into<String>,
    created_at: DateTime<Utc>,
) -> ShortLinkRecord {
    ShortLinkRecord {
        id: Uuid::new_v4().to_string(),
        short_id: generate_short_id(),
        link: link.into(),
        created_at,
    }
}
