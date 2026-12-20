//! Phase 5.9:
//! - RFC 5545 `.ics` Calendar Feeds (`OnCallCalendarAPI`, `ScheduledMaintenanceCalendarAPI`,
//!   `ICalendar`, `CalendarFeedToken`)
//! - `ShortLinkAPI` (8-char `shortId`, `"status"` health check, 3-day billing TTL)
//! - `ToolImportAPI` (human-only; reads and imports queued as Worker jobs, see
//!   `crate::tool_import`)
//! - `StatusAPI` & `VersionAPI` (mounted on both `/{appName}` and `/`, 5s TTL cache for
//!   success & failure, single-flight deduplication, 3500ms `/status/ready` ceiling,
//!   process-only `/status/live`).

use crate::calendar_feed_cache::{
    maintenance_key, segments_key, CachedCalendarBody, CalendarFeedCache, FeedCacheKeys,
    RenderClaim,
};
use crate::calendar_feed_urls;
use crate::oncall_calendar_feed as oncall;
use crate::state::{
    CachedHealthOutcome, CalendarFeedFacts, CalendarFeedKind, CalendarFeedRecord,
    CalendarFeedSchedule, PlatformDomainState, ShortLinkRecord, StoreResult,
};
use crate::{
    assert_authenticated_project_member, assert_can_write, assert_credentials_present,
    assert_on_plan, PlatformError, RequestHeaders,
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
use ou_domain_incidents::policy_runs::shift_materializer::MaterializedShift;
use ou_security::{OnCallCalendarFeedRateLimit, RateLimitDecision};
use rand::RngCore;
use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use subtle::ConstantTimeEq as _;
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
/// Default past days for scheduled maintenance team calendar feeds (`TEAM_CALENDAR_PAST_DAYS`).
pub const TEAM_MAINTENANCE_PAST_DAYS: u32 = 90;
/// Default future days for scheduled maintenance team calendar feeds (`TEAM_CALENDAR_FUTURE_DAYS`).
pub const TEAM_MAINTENANCE_FUTURE_DAYS: u32 = 365;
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
        &feed,
        matched_previous,
        &hash,
        schedule_filter,
        now,
    )
    .await
}

/// The rest of a scheduled maintenance feed's fetch, once its link is known: a calendar kept
/// for the 300 s its `Cache-Control` promises, under the link, when its token was minted and
/// the UTC day, with one render of a key shared by the requests that arrive while it runs
/// (`MaintenanceCalendarFeedCache.getOrRender`). A render that fails is an error, as Node's
/// was: nothing stale is served.
async fn serve_maintenance_feed(
    state: &PlatformDomainState,
    method: &Method,
    headers: &RequestHeaders,
    feed: &CalendarFeedRecord,
    matched_previous: bool,
    now: DateTime<Utc>,
) -> Response {
    let disposition = "inline; filename=\"oneuptime-maintenance.ics\"";
    let prod_id = "-//OneUptime//Scheduled Maintenance Calendar Feed//EN";
    let is_head = *method == Method::HEAD;
    if matched_previous {
        return send_empty_calendar(
            feed,
            prod_id,
            disposition,
            "This calendar link was rotated. Subscribe to the new link from OneUptime to resume updates.",
            headers,
            is_head,
        );
    }
    if !feed.is_enabled {
        return send_empty_calendar(
            feed,
            prod_id,
            disposition,
            "This calendar feed is currently disabled in OneUptime.",
            headers,
            is_head,
        );
    }
    if !feed.plan_enabled {
        return send_empty_calendar(
            feed,
            prod_id,
            disposition,
            "Calendar feeds are not included in this project's current plan.",
            headers,
            is_head,
        );
    }

    let key = maintenance_key(feed, now);
    let cache = &state.calendar_feed_cache;
    let kept = match cache.maintenance_body(&key).await {
        Some(kept) => kept,
        None => match cache.claim_maintenance(&key) {
            RenderClaim::Mine(ticket) => {
                // Failing, the ticket is dropped unfinished: whoever waits is told so.
                let made = match render_maintenance(state, feed, prod_id, now).await {
                    Ok(made) => made,
                    Err(err) => return err.into_response(),
                };
                cache.keep_maintenance_body(&key, &made).await;
                ticket.finish(Some(&made));
                made
            }
            RenderClaim::Theirs(working) => match CalendarFeedCache::joined(working).await {
                Some(made) => made,
                None => {
                    return PlatformError::Internal(
                        "The maintenance calendar could not be rendered.".to_string(),
                    )
                    .into_response()
                }
            },
        },
    };
    // Only a real, current, turned-on link's fetch is worth counting.
    record_feed_fetch(state, feed, method, headers, now, false).await;
    build_ics_http_response(
        &kept.body,
        &kept.etag,
        kept.last_modified,
        disposition,
        None,
        headers,
        is_head,
    )
}

/// A project's maintenance calendar, rendered now (`TeamMaintenanceCalendar.render`): its
/// `Last-Modified` is when it was rendered.
async fn render_maintenance(
    state: &PlatformDomainState,
    feed: &CalendarFeedRecord,
    prod_id: &str,
    now: DateTime<Utc>,
) -> Result<CachedCalendarBody, PlatformError> {
    if feed.simulate_render_delay_ms > 0 {
        tokio::time::sleep(std::time::Duration::from_millis(
            feed.simulate_render_delay_ms,
        ))
        .await;
    }
    if feed.simulate_render_error {
        return Err(PlatformError::Internal(
            "The maintenance calendar could not be rendered.".to_string(),
        ));
    }
    let (events, _) = maintenance_events(state, feed, now).await?;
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
    let body = serialize_icalendar(&meta, &events)
        .map_err(|err| PlatformError::Internal(format!("{err}")))?;
    Ok(CachedCalendarBody {
        etag: compute_strong_etag(&body),
        body,
        last_modified: now,
        truncated: false,
    })
}

/// What one fetch of an on-call feed is served (`FeedRenderOutcome`).
enum OnCallOutcome {
    /// A calendar: rendered now, kept from a render of the last five minutes, or the last
    /// good one (`stale`).
    Calendar {
        kept: CachedCalendarBody,
        stale: bool,
        truncated: bool,
    },
    /// Nothing can be served (`Unavailable`).
    Unavailable,
}

/// The rest of an on-call feed's fetch, once its link is known (`serveFeed`): the reasons it
/// shows nothing decided before anything is rendered or read from a cache, then the render,
/// then the fetch written down.
#[allow(clippy::too_many_arguments)]
async fn serve_on_call_feed(
    state: &PlatformDomainState,
    method: &Method,
    headers: &RequestHeaders,
    feed: &CalendarFeedRecord,
    matched_previous: bool,
    hash: &str,
    schedule_filter: Option<&str>,
    now: DateTime<Utc>,
) -> Response {
    let disposition = "inline; filename=\"oneuptime-on-call.ics\"";
    let is_head = *method == Method::HEAD;
    let kind = on_call_kind(feed.kind);

    // Somebody who left the project, a link replaced, a feed turned off: an empty calendar
    // saying so, which makes a subscribed calendar clear its copy. Not a fetch to count.
    let refusal = if feed.kind == CalendarFeedKind::OnCallUser && !feed.owner_is_project_member {
        Some(oncall::NOT_A_PROJECT_MEMBER_REASON)
    } else if matched_previous {
        Some(oncall::TOKEN_ROTATED_REASON)
    } else if !feed.is_enabled {
        Some(oncall::FEED_DISABLED_REASON)
    } else {
        None
    };
    let outcome = match refusal {
        Some(reason) => {
            match empty_outcome(kind, &oncall::CalendarNames::default(), None, reason, now) {
                Ok(outcome) => outcome,
                Err(err) => return err.into_response(),
            }
        }
        None => match render_on_call_feed(state, feed, kind, hash, schedule_filter, now).await {
            Ok(outcome) => outcome,
            Err(err) => return err.into_response(),
        },
    };
    let OnCallOutcome::Calendar {
        kept,
        stale,
        truncated,
    } = outcome
    else {
        return PlatformError::ServiceUnavailable {
            message: "The calendar feed cannot be rendered right now. Please try again later."
                .to_string(),
            retry_after_secs: Some(oncall::RENDER_CAP_RETRY_AFTER_SECONDS),
        }
        .into_response();
    };
    if refusal.is_none() {
        record_feed_fetch(state, feed, method, headers, now, truncated || stale).await;
    }
    build_ics_http_response(
        &kept.body,
        &kept.etag,
        kept.last_modified,
        disposition,
        stale.then_some(STALE_WARNING_HEADER),
        headers,
        is_head,
    )
}

fn on_call_kind(kind: CalendarFeedKind) -> oncall::OnCallFeedKind {
    match kind {
        CalendarFeedKind::OnCallSchedule => oncall::OnCallFeedKind::Schedule,
        CalendarFeedKind::OnCallProject => oncall::OnCallFeedKind::Project,
        CalendarFeedKind::OnCallUser | CalendarFeedKind::ScheduledMaintenanceProject => {
            oncall::OnCallFeedKind::Personal
        }
    }
}

/// The empty calendar that says why it shows nothing (`buildEmptyOutcome`): sent as it is
/// made, never kept, and modified when it is sent.
fn empty_outcome(
    kind: oncall::OnCallFeedKind,
    names: &oncall::CalendarNames,
    timezone: Option<&str>,
    reason: &str,
    now: DateTime<Utc>,
) -> Result<OnCallOutcome, PlatformError> {
    let body = oncall::render_empty(kind, names, timezone, reason)?;
    Ok(OnCallOutcome::Calendar {
        kept: CachedCalendarBody {
            etag: compute_strong_etag(&body),
            body,
            last_modified: now,
            truncated: false,
        },
        stale: false,
        truncated: false,
    })
}

/// What an on-call feed is rendered from, or why it shows nothing (`RenderContext`).
struct OnCallContext {
    schedules: Vec<CalendarFeedSchedule>,
    names: oncall::CalendarNames,
    viewer_timezone: Option<String>,
    calendar_timezone: Option<String>,
}

/// Who may see what in a feed, decided on every fetch (`resolveContext`): an empty calendar's
/// reason, its names and zone, or the schedules the feed is rendered from.
fn on_call_context(
    feed: &CalendarFeedRecord,
    schedule_filter: Option<&str>,
    facts: CalendarFeedFacts,
) -> Result<OnCallContext, (&'static str, oncall::CalendarNames, Option<String>)> {
    let mut names = oncall::CalendarNames::default();
    match feed.kind {
        CalendarFeedKind::OnCallSchedule => {
            let Some(schedule) = facts.schedules.first().cloned() else {
                return Err((oncall::SCHEDULE_MISSING_REASON, names, None));
            };
            names.schedule_name = Some(schedule.name.clone());
            if !feed.plan_enabled {
                return Err((oncall::PLAN_REASON, names, schedule.timezone));
            }
            Ok(OnCallContext {
                calendar_timezone: schedule.timezone.clone(),
                schedules: vec![schedule],
                names,
                viewer_timezone: None,
            })
        }
        CalendarFeedKind::OnCallProject => {
            if !facts.project_exists {
                return Err((oncall::PROJECT_MISSING_REASON, names, None));
            }
            names.project_name = facts.project_name;
            if !feed.plan_enabled {
                return Err((oncall::PLAN_REASON, names, None));
            }
            if facts.schedules.is_empty() {
                return Err((oncall::NO_PROJECT_SCHEDULES_REASON, names, None));
            }
            Ok(OnCallContext {
                schedules: facts.schedules,
                names,
                viewer_timezone: None,
                calendar_timezone: None,
            })
        }
        CalendarFeedKind::OnCallUser | CalendarFeedKind::ScheduledMaintenanceProject => {
            if !facts.owner_exists {
                return Err((oncall::USER_MISSING_REASON, names, None));
            }
            let viewer = facts.owner_timezone;
            if !feed.plan_enabled {
                return Err((oncall::PLAN_REASON, names, viewer));
            }
            names.filter_schedule_name = facts.filter_schedule_name;
            if facts.schedules.is_empty() {
                let reason = if schedule_filter.is_some() {
                    oncall::FILTERED_SCHEDULE_REASON
                } else {
                    oncall::NO_SCHEDULES_REASON
                };
                return Err((reason, names, viewer));
            }
            Ok(OnCallContext {
                schedules: facts.schedules,
                names,
                calendar_timezone: viewer.clone(),
                viewer_timezone: viewer,
            })
        }
    }
}

/// An on-call feed's calendar (`OnCallCalendarFeedRenderer.render`): its context, then its
/// body from the last five minutes, else a render in one of the process's slots from each
/// schedule's shifts (kept an hour and shared by every feed that reads it), else the last
/// good body, else nothing.
async fn render_on_call_feed(
    state: &PlatformDomainState,
    feed: &CalendarFeedRecord,
    kind: oncall::OnCallFeedKind,
    hash: &str,
    schedule_filter: Option<&str>,
    now: DateTime<Utc>,
) -> Result<OnCallOutcome, PlatformError> {
    let window = feed_window(feed, now);
    let facts = state
        .store
        .read_calendar_feed_facts(feed, schedule_filter, window.start, window.end)
        .await?;
    let context = match on_call_context(feed, schedule_filter, facts) {
        Ok(context) => context,
        Err((reason, names, timezone)) => {
            return empty_outcome(kind, &names, timezone.as_deref(), reason, now);
        }
    };
    let keys = FeedCacheKeys::new(
        feed,
        hash,
        schedule_filter,
        window.past_days,
        window.future_days,
        &context.schedules,
        now,
    );

    // Rendered in the last 300 s: served that render, neither rendered again nor timed.
    if let Some(kept) = state.calendar_feed_cache.body(&keys.body).await {
        let truncated = kept.truncated;
        return Ok(OnCallOutcome::Calendar {
            kept,
            stale: false,
            truncated,
        });
    }

    let Ok(_permit) = state.calendar_render_semaphore.try_acquire() else {
        return Ok(last_good_or_unavailable(state, &keys).await);
    };
    let started = std::time::Instant::now();
    if feed.simulate_render_delay_ms > 0 {
        tokio::time::sleep(std::time::Duration::from_millis(
            feed.simulate_render_delay_ms,
        ))
        .await;
    }
    if feed.simulate_render_error {
        return Ok(last_good_or_unavailable(state, &keys).await);
    }
    match render_from_schedules(state, feed, kind, &context, &window, &keys, now).await {
        Ok(Some(outcome)) => {
            if let OnCallOutcome::Calendar { kept, .. } = &outcome {
                ou_runtime::app_metrics::notification::record_calendar_render(
                    match kind {
                        oncall::OnCallFeedKind::Personal => "user",
                        oncall::OnCallFeedKind::Schedule => "schedule",
                        oncall::OnCallFeedKind::Project => "project",
                    },
                    started.elapsed(),
                    kept.body.matches("BEGIN:VEVENT").count(),
                );
            }
            Ok(outcome)
        }
        // Too complex to work out whole, and a complete body is kept: that is better.
        Ok(None) => Ok(last_good_or_unavailable(state, &keys).await),
        Err(err) => {
            tracing::warn!(%err, feed_id = %feed.id, "an on-call calendar feed could not be rendered");
            Ok(last_good_or_unavailable(state, &keys).await)
        }
    }
}

/// The render itself, from each schedule's shifts: `None` when a schedule was too complex to
/// work out whole and a complete body is kept to serve instead.
#[allow(clippy::too_many_arguments)]
async fn render_from_schedules(
    state: &PlatformDomainState,
    feed: &CalendarFeedRecord,
    kind: oncall::OnCallFeedKind,
    context: &OnCallContext,
    window: &FeedWindow,
    keys: &FeedCacheKeys,
    now: DateTime<Utc>,
) -> Result<Option<OnCallOutcome>, PlatformError> {
    let segments = load_schedule_segments(
        state,
        &feed.project_id,
        &context.schedules,
        (window.start, window.end),
        now,
    )
    .await?;
    let capped: Vec<&oncall::ScheduleSegments> = segments
        .iter()
        .filter(|segment| segment.truncated)
        .collect();
    if !capped.is_empty()
        && state
            .calendar_feed_cache
            .last_good(&keys.last_good)
            .await
            .is_some()
    {
        tracing::warn!(feed_id = %feed.id, "an on-call calendar feed hit the iteration cap; serving its last good body");
        return Ok(None);
    }

    // Every schedule's shifts before a personal feed keeps its owner's: a policy's override
    // hands its shift to somebody else, and the owner's own event says so.
    let mut all_shifts: Vec<MaterializedShift> = segments
        .iter()
        .flat_map(|segment| segment.shifts.iter().cloned())
        .collect();
    oncall::sort_by_start(&mut all_shifts);
    let shifts: Vec<MaterializedShift> = match (kind, feed.user_id.as_deref()) {
        (oncall::OnCallFeedKind::Personal, Some(owner)) => all_shifts
            .iter()
            .filter(|shift| shift.user_id.eq_ignore_ascii_case(owner))
            .cloned()
            .collect(),
        _ => all_shifts.clone(),
    };
    let fit = oncall::shrink_window_to_fit(&shifts, window.start, window.end, CALENDAR_MAX_EVENTS);
    let mut notes = Vec::new();
    if fit.truncated {
        notes.push(format!(
            "Shortened to {} days ahead because the feed would exceed {CALENDAR_MAX_EVENTS} events.",
            (i64::from(window.future_days) - fit.days_dropped).max(0)
        ));
    }
    if !capped.is_empty() {
        let names: Vec<&str> = capped
            .iter()
            .map(|segment| segment.schedule_name.as_str())
            .collect();
        notes.push(format!(
            "Some shifts may be missing: the schedule {} is too complex to expand fully. Simplify its layers or shorten the feed window.",
            names.join(", ")
        ));
    }
    let dashboard_url = format!(
        "{}://{}/dashboard",
        state.config.http_protocol.trim().trim_end_matches("://"),
        state.config.host.trim_end_matches('/')
    );
    let (gap_events, gaps_truncated) =
        if kind != oncall::OnCallFeedKind::Personal && feed.include_coverage_gaps {
            oncall::feed_gap_events(
                &segments,
                window.start,
                fit.feed_end,
                feed.minimum_gap_minutes,
                &dashboard_url,
            )
        } else {
            (Vec::new(), false)
        };
    if gaps_truncated {
        notes.push(format!(
            "Only the first {} coverage gaps are shown.",
            oncall::MAX_GAP_EVENTS
        ));
    }
    let rendered = oncall::render(oncall::FeedRender {
        kind,
        shifts: &fit.shifts,
        context_shifts: &all_shifts,
        dashboard_url: &dashboard_url,
        viewer_timezone: context.viewer_timezone.as_deref(),
        calendar_timezone: context.calendar_timezone.as_deref(),
        names: &context.names,
        notes: &notes,
        gap_events,
        now,
    })?;
    let truncated = fit.truncated || !capped.is_empty() || gaps_truncated;
    // `Last-Modified` is when this body was rendered, not the schedules' last edit (which
    // the body carries as LAST-MODIFIED): the body changes with no edit too, as the window
    // rolls at midnight and shifts start, and a client asking with If-Modified-Since alone
    // must not be told nothing changed while its calendar runs out of shifts.
    let kept = CachedCalendarBody {
        etag: compute_strong_etag(&rendered.body),
        body: rendered.body,
        last_modified: now,
        truncated,
    };
    state.calendar_feed_cache.keep_body(&keys.body, &kept).await;
    // A body missing shifts is never the last good one: the next complete render would be
    // shadowed by it on the next failure.
    if capped.is_empty() {
        state
            .calendar_feed_cache
            .keep_last_good(&keys.last_good, &kept)
            .await;
    }
    Ok(Some(OnCallOutcome::Calendar {
        kept,
        stale: false,
        truncated,
    }))
}

/// Each of `schedules`' shifts over `window`, in their order (`loadScheduleSegmentsBatch`):
/// those kept, those another fetch of this process is working out, and the rest worked out
/// together in one pass and kept for the next feed or `/my-shifts` that reads them
/// (`getOrRenderScheduleSegmentsBatch`).
async fn load_schedule_segments(
    state: &PlatformDomainState,
    project_id: &str,
    schedules: &[CalendarFeedSchedule],
    window: (DateTime<Utc>, DateTime<Utc>),
    now: DateTime<Utc>,
) -> Result<Vec<oncall::ScheduleSegments>, PlatformError> {
    let (window_start, window_end) = window;
    let cache = &state.calendar_feed_cache;
    let mut found: HashMap<String, oncall::ScheduleSegments> = HashMap::new();
    let mut missing: Vec<CalendarFeedSchedule> = Vec::new();
    let mut mine = Vec::new();
    let mut joining = Vec::new();
    let mut seen = HashSet::new();
    for schedule in schedules {
        if !seen.insert(schedule.id.as_str()) {
            continue;
        }
        let key = segments_key(
            &schedule.id,
            schedule.shift_config_version,
            window_start,
            window_end,
        );
        if let Some(kept) = cache.schedule_segments(&key).await {
            found.insert(schedule.id.clone(), kept);
            continue;
        }
        match cache.claim_segments(&key) {
            RenderClaim::Mine(render) => {
                missing.push(schedule.clone());
                mine.push((schedule.id.clone(), key, render));
            }
            RenderClaim::Theirs(working) => joining.push((schedule.id.clone(), working)),
        }
    }
    if !missing.is_empty() {
        // Failing, every claim is dropped unfinished: whoever waits is told it failed.
        let worked_out = state
            .store
            .materialize_calendar_schedules(project_id, &missing, window_start, window_end, now)
            .await?;
        for (id, key, render) in mine {
            let segments = worked_out
                .iter()
                .find(|segments| segments.schedule_id == id);
            if let Some(segments) = segments {
                cache.keep_schedule_segments(&key, segments).await;
                found.insert(id, segments.clone());
            }
            render.finish(segments);
        }
    }
    for (id, working) in joining {
        let Some(segments) = CalendarFeedCache::joined(working).await else {
            return Err(PlatformError::Internal(
                "a schedule another fetch was working out could not be worked out".to_string(),
            ));
        };
        found.insert(id, segments);
    }
    Ok(schedules
        .iter()
        .filter_map(|schedule| found.remove(&schedule.id))
        .collect())
}

/// The last good body, flagged stale, else nothing at all (`fallBackToLastGood`).
async fn last_good_or_unavailable(
    state: &PlatformDomainState,
    keys: &FeedCacheKeys,
) -> OnCallOutcome {
    match state.calendar_feed_cache.last_good(&keys.last_good).await {
        Some(kept) => OnCallOutcome::Calendar {
            kept,
            stale: true,
            truncated: true,
        },
        None => OnCallOutcome::Unavailable,
    }
}

/// What a served fetch of a calendar feed tells its settings (`recordFetch`): one more fetch,
/// when, the kind of calendar app (never the raw `User-Agent`), and whether what it was served
/// left events out (an on-call feed's alone); written for a `GET` at most once in five
/// minutes (`shouldRecordFetch`). The calendar is sent whether or not this could be written.
async fn record_feed_fetch(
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

/// A maintenance feed's events: the project's maintenance from 90 days back to a year ahead.
async fn maintenance_events(
    state: &PlatformDomainState,
    feed: &CalendarFeedRecord,
    now: DateTime<Utc>,
) -> StoreResult<(Vec<ICalendarEvent>, bool)> {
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
    Ok((items, truncated))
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

/// How long a calendar may be kept by its client (`CALENDAR_RESPONSE_MAX_AGE_SECONDS`).
const CALENDAR_RESPONSE_MAX_AGE_SECONDS: i64 = 300;

/// An instant as HTTP dates are written (`Date.toUTCString`).
fn http_date(at: DateTime<Utc>) -> String {
    at.format("%a, %d %b %Y %H:%M:%S GMT").to_string()
}

/// Whether the client's copy is the one it would be sent (Express's `req.fresh`): a request
/// that asks with neither `If-None-Match` nor `If-Modified-Since`, or with
/// `Cache-Control: no-cache`, never is; `If-None-Match` must name this `ETag` (`*` names any),
/// and `If-Modified-Since` must be no earlier than `Last-Modified`.
fn is_fresh(req_headers: &HeaderMap, etag: &str, last_modified: DateTime<Utc>) -> bool {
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

// ============================================================================
// Session Calendar Feed Management Routes
// ============================================================================

/// A feed's settings as its status gives them (`buildFeedStatus`): a personal feed's whether
/// it shows the shifts its owner covers for others, and its days; a schedule or project
/// feed's whether it shows coverage gaps and the shortest it shows, its days, and whether
/// its link is regenerated when a member leaves; a maintenance feed's fixed window (`90`..`365`).
/// A feed that does not exist yet has the settings a new one starts with (`defaultSettings`).
fn feed_settings_json(feed: Option<&CalendarFeedRecord>, kind: CalendarFeedKind) -> Value {
    let (past_days, future_days) = feed.map_or(
        (DEFAULT_ON_CALL_PAST_DAYS, DEFAULT_ON_CALL_FUTURE_DAYS),
        |f| (f.past_days, f.future_days),
    );
    match kind {
        CalendarFeedKind::OnCallUser => json!({
            "includeCoveringShifts": feed.is_none_or(|f| f.include_covering_shifts),
            "pastDays": past_days,
            "futureDays": future_days,
        }),
        CalendarFeedKind::OnCallSchedule | CalendarFeedKind::OnCallProject => json!({
            "includeCoverageGaps": feed.is_some_and(|f| f.include_coverage_gaps),
            "minimumGapMinutes": feed.map_or(60, |f| f.minimum_gap_minutes),
            "pastDays": past_days,
            "futureDays": future_days,
            "rotateWhenMemberLeaves": feed.is_some_and(|f| f.rotate_when_member_leaves),
        }),
        CalendarFeedKind::ScheduledMaintenanceProject => json!({
            "pastDays": TEAM_MAINTENANCE_PAST_DAYS,
            "futureDays": TEAM_MAINTENANCE_FUTURE_DAYS,
        }),
    }
}

fn build_feed_status_json(
    state: &PlatformDomainState,
    feed: Option<&CalendarFeedRecord>,
    kind: CalendarFeedKind,
) -> Value {
    let settings = feed_settings_json(feed, kind);
    let host_warning = calendar_feed_urls::get_host_warning(&state.config.host);
    let protocol_warning =
        calendar_feed_urls::get_protocol_warning(kind, &state.config.http_protocol);
    let private_host = calendar_feed_urls::get_private_host(&state.config.host);

    let Some(f) = feed else {
        let mut absent = json!({
            "exists": false,
            "feedId": Value::Null,
            "isEnabled": false,
            "needsRegeneration": false,
            "tokenHint": Value::Null,
            "rotatedAt": Value::Null,
            "previousTokenExpiresAt": Value::Null,
            "lastFetchedAt": Value::Null,
            "lastFetchedClient": Value::Null,
            "fetchCount": 0,
            "lastRenderTruncated": false,
            "settings": settings,
            "urls": Value::Null,
            "hostWarning": host_warning,
            "protocolWarning": protocol_warning,
            "privateHost": private_host,
        });
        if kind == CalendarFeedKind::ScheduledMaintenanceProject {
            if let Some(fields) = absent.as_object_mut() {
                fields.insert("refusedReason".to_string(), Value::Null);
            }
        }
        return absent;
    };

    let token = ou_crypto::decrypt_strict(&f.encrypted_token, &state.config.encryption_secret)
        .filter(|tok| {
            is_valid_calendar_token_shape(tok)
                && !f.token_hash.is_empty()
                && bool::from(
                    hash_calendar_feed_token(tok)
                        .as_bytes()
                        .ct_eq(f.token_hash.to_ascii_lowercase().as_bytes()),
                )
        });
    let needs_regeneration = token.is_none();
    let urls = token.map(|tok| {
        calendar_feed_urls::build_feed_urls(
            kind,
            &tok,
            &state.config.host,
            &state.config.http_protocol,
        )
    });
    let token_hint = (!f.token_hint.is_empty()).then_some(f.token_hint.as_str());
    let last_fetched_client = f.last_fetched_client.as_deref().filter(|s| !s.is_empty());
    let last_render_truncated = if kind == CalendarFeedKind::ScheduledMaintenanceProject {
        false
    } else {
        f.last_render_truncated
    };

    let mut status = json!({
        "exists": true,
        "feedId": f.id,
        "isEnabled": f.is_enabled,
        "needsRegeneration": needs_regeneration,
        "tokenHint": token_hint,
        "rotatedAt": oncall::iso_millis(f.rotated_at),
        "previousTokenExpiresAt": f.previous_token_expires_at.map(oncall::iso_millis),
        "lastFetchedAt": f.last_fetched_at.map(oncall::iso_millis),
        "lastFetchedClient": last_fetched_client,
        "fetchCount": f.fetch_count,
        "lastRenderTruncated": last_render_truncated,
        "settings": settings,
        "urls": urls,
        "hostWarning": host_warning,
        "protocolWarning": protocol_warning,
        "privateHost": private_host,
    });
    if kind == CalendarFeedKind::ScheduledMaintenanceProject {
        if let Some(fields) = status.as_object_mut() {
            fields.insert("refusedReason".to_string(), Value::Null);
        }
    }
    status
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
            include_coverage_gaps: false,
            minimum_gap_minutes: 60,
            rotate_when_member_leaves: false,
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
        let mut refused = build_feed_status_json(&state, None, CalendarFeedKind::OnCallProject);
        if let Some(fields) = refused.as_object_mut() {
            fields.insert(
                "refusedReason".to_string(),
                Value::String(
                    "You can see only some of this project's on-call schedules, so its calendar link, which shows every schedule, is not yours to use. Ask a Project Admin for access to every schedule."
                        .to_string(),
                ),
            );
        }
        return Ok(Json(refused));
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

/// The caller's own shifts between `from` and `to` (`MY_SHIFTS_ROUTE`): in the project of
/// their `tenantid` when they send one (the Dashboard), else in every project they are a
/// member of now (the mobile app), worked out from each schedule's layers and overrides
/// through the schedules the feeds keep, those to come as well as the current one, by start
/// (`materializeUserShifts`). Held to half the render slots, so the feeds' calendar clients
/// always have the other half: none free is a 503 the mobile app answers with its roster.
async fn on_call_my_shifts(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>, PlatformError> {
    let principal = assert_credentials_present(&headers)?;
    let Some(user_id) = principal.user_id.clone() else {
        return Err(PlatformError::NotAuthorized(
            "A logged-in user is required.".to_string(),
        ));
    };
    let project_ids = match principal.project_id.clone() {
        Some(_) if !principal.is_project_member => {
            return Err(PlatformError::NotAuthorized(
                "You are not authorized to access this project's data.".to_string(),
            ));
        }
        Some(project_id) => vec![project_id],
        // Never one they left, even while a layer or an override of it still names them.
        None => state.store.list_member_project_ids(&user_id).await?,
    };
    let now = state.config.now();
    let (from, to) = oncall::my_shifts_window(
        query.get("from").map(String::as_str),
        query.get("to").map(String::as_str),
        now,
        i64::from(MAX_ON_CALL_PAST_DAYS),
        i64::from(MAX_ON_CALL_FUTURE_DAYS),
    )
    .map_err(|message| PlatformError::BadData(message.to_string()))?;
    if project_ids.is_empty() {
        return Ok(Json(json!({
            "shifts": [],
            "truncated": false,
            "generatedAt": oncall::iso_millis(now),
        })));
    }
    let Some(_slot) = session_render_slot(&state) else {
        return Err(PlatformError::ServiceUnavailable {
            message: "The calendar feed cannot be rendered right now. Please try again later."
                .to_string(),
            retry_after_secs: Some(oncall::RENDER_CAP_RETRY_AFTER_SECONDS),
        });
    };
    let window = oncall::my_shifts_days(from, to);
    let mut by_project: BTreeMap<String, Vec<CalendarFeedSchedule>> = BTreeMap::new();
    let mut project_names: HashMap<String, String> = HashMap::new();
    for found in state
        .store
        .list_user_shift_schedules(&user_id, &project_ids, window.0, window.1)
        .await?
    {
        if let Some(name) = found.project_name {
            project_names.insert(found.project_id.clone(), name);
        }
        by_project
            .entry(found.project_id)
            .or_default()
            .push(found.schedule);
    }
    let mut segments = Vec::new();
    for (project_id, schedules) in &by_project {
        segments.extend(load_schedule_segments(&state, project_id, schedules, window, now).await?);
    }
    let mut shifts: Vec<MaterializedShift> = segments
        .iter()
        .flat_map(|segment| segment.shifts.iter())
        .filter(|shift| shift.user_id.eq_ignore_ascii_case(&user_id))
        .filter(|shift| shift.start < to && shift.end > from)
        .cloned()
        .collect();
    oncall::sort_by_start(&mut shifts);
    let shifts: Vec<Value> = shifts
        .iter()
        .map(|shift| {
            let project_name = project_names
                .get(&shift.project_id.to_string())
                .map(String::as_str);
            oncall::my_shift_json(shift, project_name, now)
        })
        .collect();
    Ok(Json(json!({
        "shifts": shifts,
        "truncated": segments.iter().any(|segment| segment.truncated),
        "generatedAt": oncall::iso_millis(now),
    })))
}

/// A render slot for a signed-in person's read (`tryAcquireRenderSlot` leaving half the slots
/// free): taken only while more than half of them are free, so the feeds' calendar clients,
/// which answer a 503 with a stale or empty calendar, always have half of them.
fn session_render_slot(state: &PlatformDomainState) -> Option<tokio::sync::SemaphorePermit<'_>> {
    let slots = state.config.calendar_render_concurrency.max(1);
    let kept_for_feeds = (slots / 2).min(slots - 1);
    let slot = state.calendar_render_semaphore.try_acquire().ok()?;
    // One of those kept for the feeds: given back at once.
    if state.calendar_render_semaphore.available_permits() < kept_for_feeds {
        return None;
    }
    Some(slot)
}

async fn maintenance_project_feed_current(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Result<Json<Value>, PlatformError> {
    let (principal, _user_id, project_id) = assert_authenticated_project_member(&headers)?;
    if !principal.reads_every_record_of("ScheduledMaintenance") {
        let mut refused =
            build_feed_status_json(&state, None, CalendarFeedKind::ScheduledMaintenanceProject);
        if let Some(fields) = refused.as_object_mut() {
            fields.insert("hostWarning".to_string(), Value::Null);
            fields.insert("protocolWarning".to_string(), Value::Null);
            fields.insert("privateHost".to_string(), Value::Null);
            fields.insert(
                "refusedReason".to_string(),
                Value::String(
                    "You can see only some of this project's maintenance events, so its calendar link, which shows every event, is not yours to use. Ask a Project Admin for access to every event."
                        .to_string(),
                ),
            );
        }
        return Ok(Json(refused));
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
