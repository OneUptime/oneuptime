//! Phase 5.9:
//! - RFC 5545 `.ics` Calendar Feeds (`OnCallCalendarAPI`, `ScheduledMaintenanceCalendarAPI`,
//!   `ICalendar`, `CalendarFeedToken`)
//! - `ShortLinkAPI` (8-char `shortId`, `"status"` health check, 3-day billing TTL)
//! - `ToolImportAPI` (human-only; reads and imports queued as Worker jobs, see
//!   `crate::tool_import`)
//! - `StatusAPI` & `VersionAPI` (mounted on both `/{appName}` and `/`, 5s TTL cache for
//!   success & failure, single-flight deduplication, 3500ms `/status/ready` ceiling,
//!   process-only `/status/live`).

mod calendar_feeds;
mod calendar_feeds_rbac;

use self::calendar_feeds::*;
use self::calendar_feeds_rbac::*;
use crate::state::{CachedHealthOutcome, PlatformDomainState, ShortLinkRecord};
use crate::{assert_authenticated_project_member, assert_can_write, PlatformError, RequestHeaders};
use axum::extract::{Path, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post};
use axum::{Json, Router};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::DatabaseRequestType;
use ou_security::OnCallCalendarFeedRateLimit;
use rand::RngCore;
use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};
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
pub(super) fn strip_line_breaks(s: &str) -> String {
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
pub(super) fn js_trim(s: &str) -> &str {
    ou_config::js::trim(s)
}

/// `^P(?:\d+W|(?:\d+D)?(?:T(?:\d+H)?(?:\d+M)?(?:\d+S)?)?)$`
pub(super) fn is_iso_8601_duration(duration: &str) -> bool {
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
pub(super) fn is_hours_minutes_seconds(time: &str) -> bool {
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
pub(super) fn is_ascii_number(s: &str) -> bool {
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
// ShortLinkAPI
// ============================================================================

pub(super) async fn short_link_redirect(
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
pub(super) fn encode_url(url: &str) -> String {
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
pub(super) fn is_url_char(c: char) -> bool {
    matches!(c, '\x21' | '\x23'..='\x3B' | '\x3D' | '\x3F'..='\x5F' | '\x61'..='\x7A' | '\x7C' | '\x7E')
}

/// `encodeURI` of one character.
pub(super) fn push_encode_uri(out: &mut String, c: char) {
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

pub(super) fn tool_import_error(error: ou_db_pg::DbError) -> PlatformError {
    use ou_db_pg::DbError;
    match error {
        DbError::BadData(message)
        | DbError::NameTaken { message, .. }
        | DbError::ValueTaken { message, .. }
        | DbError::ReauthenticationRequired { message, .. }
        | DbError::Conflict(message) => PlatformError::BadData(message),
        DbError::TooManyRequestsWithRetryAfter {
            message,
            retry_after_secs,
        } => PlatformError::TooManyRequests {
            message,
            retry_after_secs,
        },
        DbError::NotAuthenticated(message) => PlatformError::NotAuthenticated(message),
        DbError::NotAuthorized(message)
        | DbError::Forbidden(message)
        | DbError::PaymentRequired(message)
        | DbError::SsoRequired(message) => PlatformError::NotAuthorized(message),
        DbError::NotFound(message) | DbError::TenantNotFound(message) => {
            PlatformError::NotFound(message)
        }
        DbError::Database(why) => PlatformError::Internal(why),
        said => PlatformError::Refused {
            code: said.exception_code(),
            message: said.to_string(),
        },
    }
}

/// The project's database: an import is kept there, and refused without it.
pub(super) fn tool_import_pool(state: &PlatformDomainState) -> Result<sqlx::PgPool, PlatformError> {
    state.store.pg_pool().cloned().ok_or_else(|| {
        PlatformError::BadData(
            "Importing from other tools needs the server's database, which this server does not have."
                .to_string(),
        )
    })
}

pub(super) fn tool_import_settings(
    state: &PlatformDomainState,
) -> crate::tool_import::runs::RunSettings {
    crate::tool_import::runs::RunSettings {
        encryption_secret: state.config.encryption_secret.clone(),
        previous_encryption_secret: state.config.previous_encryption_secret.clone(),
        billing_enabled: state.config.is_billing_enabled,
        subscription_plans: state.config.subscription_plans.clone(),
        free_plan_active_monitor_limit: state.config.free_plan_active_monitor_limit,
        blocks_private_addresses: state.config.blocks_private_addresses,
        pays_as_it_goes: state.watched_table_billing.pays_as_it_goes.clone(),
    }
}

/// The tool `body` names, and whether the caller may create anything it
/// brings over (`ToolImportAPIAccess.assertCanImportAnything`).
pub(super) fn assert_tool_import_allowed(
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

pub(super) fn tool_import_rbac(state: &PlatformDomainState) -> ou_db_pg::RbacEngine {
    ou_db_pg::RbacEngine::new().with_billing_enabled(state.config.is_billing_enabled)
}

pub(super) async fn tool_import_list_runs(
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

pub(super) async fn tool_import_read(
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

pub(super) async fn tool_import_upload(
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

pub(super) async fn tool_import_get_run(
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

pub(super) async fn tool_import_start_run(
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

pub(super) async fn tool_import_cancel_run(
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

pub(super) async fn version_handler(State(state): State<Arc<PlatformDomainState>>) -> Json<Value> {
    Json(json!({
        "version": state.config.app_version,
        "commit": state.config.git_sha,
    }))
}

pub(super) async fn app_name_handler(State(state): State<Arc<PlatformDomainState>>) -> Json<Value> {
    Json(json!({ "app": state.config.app_name }))
}

pub(super) async fn status_ok_handler() -> Json<Value> {
    Json(json!({ "status": "ok" }))
}

/// A status check's probe: `Ok`, or the status and message it fails with.
pub(super) type HealthCheckProbe = Pin<Box<dyn Future<Output = Result<(), (u16, String)>> + Send>>;

/// StatusAPI.runCachedCheck: a check that ran in the last TTL answers from
/// the cache; otherwise callers share the one check in flight.
pub(super) async fn run_cached_health_check(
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
                ou_runtime::requests::spawn(finish_health_check(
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
pub(super) async fn finish_health_check(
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

pub(super) fn outcome_to_response(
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
                Err(PlatformError::failed(message))
            }
        }
    }
}

pub(super) async fn status_ready_handler(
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

pub(super) async fn status_live_handler(
    State(state): State<Arc<PlatformDomainState>>,
) -> Result<Json<Value>, PlatformError> {
    if let Some(reason) = state.config.process_liveness_error.read().clone() {
        return Err(PlatformError::failed(format!(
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

pub(super) async fn status_database_handler(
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

pub(super) async fn status_global_cache_handler(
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

pub(super) async fn status_analytics_database_handler(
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pg_store::PgPlatformStore;
    use crate::state::{CallerPrincipal, CredentialKind, PlatformConfig};
    use axum::http::HeaderMap;
    use ou_db_pg::{InteractionProps, UserPermission, UserTenantAccessPermission, UserType};
    use std::collections::HashSet;

    #[tokio::test]
    async fn tool_import_route_handlers_and_version_handler_work_against_live_pg(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project_id = Uuid::new_v4();
        let user_id = Uuid::new_v4();

        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, 'TI Routes', $2, NOW(), NOW())"#,
        )
        .bind(project_id)
        .bind(format!("ti-rt-{}", project_id.simple()))
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "name", "slug", "email", "isEmailVerified", "createdAt", "updatedAt")
               VALUES ($1, 1, 'Importer', $2, $3, true, NOW(), NOW())"#,
        )
        .bind(user_id)
        .bind(format!("ti-u-{}", user_id.simple()))
        .bind(format!("ti-u-{}@example.test", user_id.simple()))
        .execute(&pool)
        .await?;

        let cfg = PlatformConfig::default();
        let pg_store = Arc::new(PgPlatformStore::new(pool.clone(), &cfg));
        let in_mem = PlatformDomainState::in_memory();
        let state = Arc::new(PlatformDomainState::with_components(
            cfg,
            pg_store,
            in_mem.data_source_executor.clone(),
            in_mem.oauth_provider.clone(),
            in_mem.health_probe.clone(),
        ));

        let mk_headers = || {
            let mut props = InteractionProps {
                user_id: Some(user_id.to_string()),
                tenant_id: Some(project_id.to_string()),
                user_type: UserType::User,
                ..Default::default()
            };
            props.user_tenant_access_permission.insert(
                project_id.to_string().to_ascii_lowercase(),
                UserTenantAccessPermission {
                    permissions: vec![UserPermission::allow("ProjectOwner")],
                    is_sso_sign_in_awaited: false,
                },
            );
            let principal = CallerPrincipal {
                kind: CredentialKind::HumanSession,
                user_id: Some(user_id.to_string()),
                user_name: None,
                project_id: Some(project_id.to_string()),
                permissions: HashSet::from(["ProjectOwner".to_string()]),
                project_wide_permissions: HashSet::from(["ProjectOwner".to_string()]),
                blocked_permissions: HashSet::new(),
                label_blocked_permissions: HashSet::new(),
                is_master_admin: false,
                is_project_member: true,
                is_read_only: false,
            };
            RequestHeaders::for_test(HeaderMap::new(), Some(principal), props)
        };

        // 1. version_handler
        let ver = version_handler(State(Arc::clone(&state))).await;
        assert!(ver.0.get("version").is_some());

        // 2. tool_import_list_runs initially empty
        let list = tool_import_list_runs(State(Arc::clone(&state)), mk_headers()).await?;
        assert!(list.0["runs"].is_array());

        // 3. tool_import_upload with valid Uptime Kuma JSON backup -> creates runId
        let upload_body = json!({
            "source": "UptimeKuma",
            "fileName": "kuma.json",
            "content": json!({
                "version": "1.23.0",
                "monitorList": [{
                    "id": 1,
                    "name": "Homepage",
                    "type": "http",
                    "url": "https://example.com",
                    "interval": 60,
                    "active": true
                }]
            }).to_string()
        });
        let uploaded =
            tool_import_upload(State(Arc::clone(&state)), mk_headers(), Json(upload_body)).await?;
        let run_id = uploaded.0["runId"]
            .as_str()
            .ok_or("expected runId")?
            .to_string();

        // 4. tool_import_get_run returns ReadyToReview plan
        let got = tool_import_get_run(
            State(Arc::clone(&state)),
            mk_headers(),
            Path(run_id.clone()),
        )
        .await?;
        assert_eq!(got.0["run"]["status"], json!("ReadyToReview"));

        // 5. tool_import_start_run starts import
        let started = tool_import_start_run(
            State(Arc::clone(&state)),
            mk_headers(),
            Path(run_id.clone()),
            Json(json!({ "selectedKeys": ["Monitor:1"] })),
        )
        .await?;
        assert_eq!(started.0["started"], json!(true));

        // 6. tool_import_cancel_run cancels the run
        let cancelled =
            tool_import_cancel_run(State(Arc::clone(&state)), mk_headers(), Path(run_id)).await?;
        assert_eq!(cancelled.0["cancelled"], json!(true));

        // 7. tool_import_read starts a PagerDuty read run
        let read_res = tool_import_read(
            State(Arc::clone(&state)),
            mk_headers(),
            Json(json!({ "source": "PagerDuty", "apiKey": "pd-test-key-123456" })),
        )
        .await?;
        assert!(read_res.0["runId"].is_string());
        Ok(())
    }
}
