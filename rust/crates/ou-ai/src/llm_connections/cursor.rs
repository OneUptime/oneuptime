//! A Cursor team, read with an Admin API key (Node's `CursorAdminClient` and `CursorConnector`):
//! every usage event - one per model request, with who made it, the model, its tokens and what
//! Cursor charged - added up by hour, person, model and service account, and how many of the
//! team's members used Cursor in the past 7 days. Never what anyone asked it: the Admin API has
//! no conversations.
//!
//! The reads, from Cursor's Admin API reference: `GET /teams/members` (the team's members, with
//! `email` and `isRemoved`), `POST /teams/filtered-usage-events` (one event per request:
//! `timestamp`, `userEmail`, `model`, `tokenUsage`, `chargedCents`, `serviceAccountName` - a page
//! at a time) and `POST /teams/daily-usage-data` (each member's day, with `isActive`). Basic
//! authentication with the key as the user name and no password; `startDate` and `endDate` in
//! epoch milliseconds, both inclusive for usage events; pages numbered from 1, at most 1000 usage
//! events a page; 60 usage-event requests a minute per team and 20 a minute for the other
//! endpoints, a 429 answered with `Retry-After: 60`; error bodies `{ error, message }`.
//!
//! How a read goes. Cursor adds its usage up by the hour and asks to be read at most once an
//! hour, so a team's month can take more requests than one run makes. Reads are by the hour and
//! can stop part way:
//!
//! - the connection keeps the hour ranges still to read (`pendingWindows`): the first read queues
//!   the backfill, each later one the hours since the last plus [`CURSOR_REREAD_HOURS`] before
//!   them (Cursor's aggregation lands late), and once a UTC day is over - after 06:00 - the whole
//!   of it again;
//! - a read takes the newest range and reads it newest first, a piece at a time - up to a day,
//!   shorter when Cursor reports many pages - each piece read in full before it counts. A request
//!   or time bound ends the read between pieces; what it read in full is written, and the rest
//!   follows a minute later;
//! - the hour in progress waits for the next read: Cursor has not added it up yet.
//!
//! Its people are counted once a UTC day (and on the first read): the members who are not
//! removed, and those of them Cursor marks active on any of the past 7 days.

use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use http::Method;
use ou_runtime::job_places::WaitsOutside;
use ou_security_connectors::{ConnectorTransport, HttpRequest};
use serde_json::{json, Map, Value};

use super::chats::{iso, parse_time, PendingWindow, PullState};
use super::error::{redact, FailureKind, LlmProviderError};
use super::http::{read_array, read_object, send_json, Step, LLM_PROVIDER_DEFAULT_TIMEOUT};
use super::test_results::{
    from_error, from_usage, TestCounts, TestFailure, TestResult, TestStatus,
    LLM_CONNECTION_TEST_DAYS,
};
use super::usage::{add_days, read_count, read_text, start_of_utc_day, UsageRecord, UsageWindow};
use super::Settings;

/// Cursor's Admin API (`CURSOR_API_BASE_URL`).
pub const CURSOR_API_BASE_URL: &str = "https://api.cursor.com";
/// Cursor's largest usage-events page (`CURSOR_EVENTS_PAGE_SIZE`).
pub const CURSOR_EVENTS_PAGE_SIZE: u64 = 1000;
/// Members a daily usage page holds (`CURSOR_DAILY_USAGE_PAGE_SIZE`).
pub const CURSOR_DAILY_USAGE_PAGE_SIZE: u64 = 250;
/// The most daily usage pages one count reads.
const MAX_DAILY_USAGE_PAGES: u64 = 40;
/// Members the daily usage pages hold at most (`CURSOR_MAX_DAILY_USAGE_MEMBERS`).
pub const CURSOR_MAX_DAILY_USAGE_MEMBERS: u64 =
    MAX_DAILY_USAGE_PAGES * CURSOR_DAILY_USAGE_PAGE_SIZE;
/// Requests start at least this far apart, endpoint by endpoint: at most 50 usage-event requests
/// a minute of Cursor's 60, and 17 of the other endpoints' 20, so the team's own tools keep some
/// of its limit (`CURSOR_EVENTS_REQUEST_SPACING_MS`, `CURSOR_OTHER_REQUEST_SPACING_MS`).
pub const CURSOR_EVENTS_REQUEST_SPACING_MS: i64 = 1200;
/// ...and for the other endpoints.
pub const CURSOR_OTHER_REQUEST_SPACING_MS: i64 = 3500;
/// What Cursor's 429 asks for (`Retry-After: 60`), waited out once in a read.
pub const CURSOR_RATE_LIMIT_WAIT_MS: i64 = 60 * 1000;
/// A server error is waited out once, this long.
const SERVER_ERROR_WAIT_MS: i64 = 2000;
/// The provider's title, in errors.
const PROVIDER_TITLE: &str = "Cursor";

/// The hours before the newest read again on every read (`CURSOR_REREAD_HOURS`).
pub const CURSOR_REREAD_HOURS: i64 = 3;
/// A UTC day is read again in full once this many hours of the next have passed
/// (`CURSOR_SETTLE_AFTER_HOURS`).
pub const CURSOR_SETTLE_AFTER_HOURS: i64 = 6;
/// The days a member's activity is looked for, before today (`CURSOR_ACTIVE_DAYS`).
pub const CURSOR_ACTIVE_DAYS: i64 = 7;
/// A piece of a range is at most a day (`CURSOR_MAX_PIECE_HOURS`)...
pub const CURSOR_MAX_PIECE_HOURS: i64 = 24;
/// ...and at most this many pages (`CURSOR_MAX_PAGES_PER_PIECE`).
pub const CURSOR_MAX_PAGES_PER_PIECE: u64 = 25;
/// An hour with more pages than this - 100,000 requests - is more than a read can take in: it
/// is left out, and the read says so (`CURSOR_MAX_PAGES_PER_HOUR`).
pub const CURSOR_MAX_PAGES_PER_HOUR: u64 = 100;
/// One read's request bound (`CURSOR_READ_MAX_REQUESTS`)...
pub const CURSOR_READ_MAX_REQUESTS: usize = 200;
/// ...and its time bound (`CURSOR_READ_MAX_DURATION_MS`).
pub const CURSOR_READ_MAX_DURATION_MS: i64 = 4 * 60 * 1000;
/// A test adds up at most this many pages of events (`CURSOR_TEST_MAX_PAGES`).
pub const CURSOR_TEST_MAX_PAGES: u64 = 5;
/// The most ranges a connection keeps still to read.
const MAX_PENDING_WINDOWS: usize = 8;
/// How far back the first read goes (Cursor's `backfillDays`).
pub const CURSOR_BACKFILL_DAYS: i64 = 30;

const HOUR_MS: i64 = 60 * 60 * 1000;
const DAY_MS: i64 = 24 * HOUR_MS;

/// The clock a read is paced by, and how it waits (`clock`, `sleep`): real time on a server, a
/// clock of a test's own in tests, which moves when the read waits.
#[async_trait]
pub trait Pacing: Send + Sync {
    /// Now, in epoch milliseconds.
    fn now_ms(&self) -> i64;
    /// Waits `ms` milliseconds.
    async fn sleep(&self, ms: i64);
}

/// Real time.
#[derive(Debug, Clone, Copy, Default)]
pub struct RealPacing;

#[async_trait]
impl Pacing for RealPacing {
    fn now_ms(&self) -> i64 {
        Utc::now().timestamp_millis()
    }

    async fn sleep(&self, ms: i64) {
        tokio::time::sleep(Duration::from_millis(u64::try_from(ms.max(0)).unwrap_or(0)))
            .outside()
            .await;
    }
}

/// Only what can be told without asking Cursor (`validateApiKey`): a key is there, and it is one
/// word. Cursor's own answer says the rest.
pub fn validate_api_key(key: &str) -> Result<(), String> {
    let key = key.trim();
    if key.is_empty() {
        return Err("Admin API key is required.".to_string());
    }
    if key.chars().any(char::is_whitespace) {
        return Err(
            "The Admin API key has a space or a line break in it. Paste the key alone.".to_string(),
        );
    }
    Ok(())
}

/// The connection's own rules (`validateSettings`).
pub fn validate(settings: &Settings) -> Result<(), String> {
    validate_api_key(&settings.secret_text("apiKey"))
}

/// One member of the team (`CursorMember`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CursorMember {
    /// Their email.
    pub email: String,
    /// Whether they were removed from the team.
    pub is_removed: bool,
}

/// One page of usage events (`CursorUsageEventsPage`).
#[derive(Debug, Clone, PartialEq)]
pub struct UsageEventsPage {
    /// The events, newest first.
    pub events: Vec<Map<String, Value>>,
    /// Every event of the range, all pages.
    pub total: u64,
    /// How many pages the range has.
    pub pages: u64,
}

/// Cursor's Admin API, for one key (`CursorAdminClient`).
pub struct CursorAdminClient<'a> {
    transport: &'a dyn ConnectorTransport,
    key: String,
    timeout: Option<Duration>,
    base_url: String,
    pacing: &'a dyn Pacing,
    wait_until_ms: Option<i64>,
    requests: usize,
    rate_limited: bool,
    last_request_at: BTreeMap<&'static str, i64>,
}

/// A client holds its key: only how much it read is printed.
impl std::fmt::Debug for CursorAdminClient<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CursorAdminClient")
            .field("requests", &self.requests)
            .field("rate_limited", &self.rate_limited)
            .finish_non_exhaustive()
    }
}

/// Cursor's reason for a failure: the message of its `{ error, message }` body (`readReason`).
pub fn read_reason(body: Option<&str>) -> String {
    let Some(parsed) = body.and_then(|body| serde_json::from_str::<Value>(body).ok()) else {
        return String::new();
    };
    let message = read_text(parsed.get("message"));
    if message.is_empty() {
        read_text(parsed.get("error"))
    } else {
        message
    }
}

/// A refused key, a key that may not read the team, and a rate limit, in words that say what to
/// do (`explain`); anything else stays as Cursor answered it.
pub fn explain(error: LlmProviderError, step: &str) -> LlmProviderError {
    let reason = read_reason(error.response_body.as_deref());
    let said = if reason.is_empty() {
        String::new()
    } else {
        format!(": {reason}")
    };
    let message = match error.status_code {
        Some(401) => format!("Cursor did not accept the key for the {step} (HTTP 401{said}). Use a Cursor Admin API key, which starts with crsr_: a team admin creates it in the Cursor dashboard under Settings, Cursor Admin API Keys."),
        Some(403) => format!("Cursor accepted the key but refused the {step} (HTTP 403{said}). Reading a team's usage takes an Admin API key of a team on the Teams or Enterprise plan, which a team admin creates under Settings, Cursor Admin API Keys."),
        Some(429) => format!("Cursor asked OneUptime to slow down (HTTP 429) on the {step}. Its Admin API takes 20 requests a minute from a team, 60 for usage events, shared with every other tool that reads it."),
        _ => return error,
    };
    LlmProviderError {
        message: redact(&message, &[]),
        ..error
    }
}

impl<'a> CursorAdminClient<'a> {
    /// A client of `key`, after its shape is checked. `wait_until_ms`: a read's deadline - a 429
    /// or a server error is waited out once when the wait ends before it; without one (a test)
    /// nothing is waited for.
    ///
    /// # Errors
    ///
    /// Why the key is refused.
    pub fn new(
        transport: &'a dyn ConnectorTransport,
        key: &str,
        timeout: Option<Duration>,
        pacing: &'a dyn Pacing,
        wait_until_ms: Option<i64>,
    ) -> Result<Self, String> {
        validate_api_key(key)?;
        Ok(Self {
            transport,
            key: key.trim().to_string(),
            timeout,
            base_url: CURSOR_API_BASE_URL.to_string(),
            pacing,
            wait_until_ms,
            requests: 0,
            rate_limited: false,
            last_request_at: BTreeMap::new(),
        })
    }

    /// How many requests it made (`getRequestCount`).
    pub fn request_count(&self) -> usize {
        self.requests
    }

    /// Whether Cursor answered any request with a 429 (`wasRateLimited`).
    pub fn was_rate_limited(&self) -> bool {
        self.rate_limited
    }

    fn authorization(&self) -> String {
        base64::engine::general_purpose::STANDARD.encode(format!("{}:", self.key))
    }

    /// The key and its Basic form: neither may appear in an error (`getSecretValues`).
    pub fn secret_values(&self) -> Vec<String> {
        vec![self.key.clone(), self.authorization()]
    }

    /// A wait the read's deadline still has room for (`canWait`).
    fn can_wait(&self, ms: i64) -> bool {
        self.wait_until_ms
            .is_some_and(|until| self.pacing.now_ms() + ms < until)
    }

    /// Waits for this endpoint's turn, then takes it (`takeTurn`).
    async fn take_turn(&mut self, path: &'static str, spacing_ms: i64) {
        if let Some(last) = self.last_request_at.get(path).copied() {
            let waited = self.pacing.now_ms() - last;
            if waited < spacing_ms {
                self.pacing.sleep(spacing_ms - waited).await;
            }
        }
        self.last_request_at.insert(path, self.pacing.now_ms());
    }

    async fn request(
        &mut self,
        method: Method,
        path: &'static str,
        body: Option<&Value>,
        step: &str,
        spacing_ms: i64,
    ) -> Result<Map<String, Value>, LlmProviderError> {
        let mut rate_limit_waits = 0;
        let mut server_error_waits = 0;
        loop {
            self.take_turn(path, spacing_ms).await;
            self.requests += 1;
            let secrets = self.secret_values();
            let timeout = self
                .timeout
                .filter(|timeout| !timeout.is_zero())
                .unwrap_or(LLM_PROVIDER_DEFAULT_TIMEOUT);
            let mut request =
                HttpRequest::new(method.clone(), format!("{}{path}", self.base_url), timeout)
                    .header("Authorization", format!("Basic {}", self.authorization()))
                    .header("Accept", "application/json");
            if let Some(body) = body {
                request = request.json(body.to_string());
            }
            let failure = match send_json(
                self.transport,
                request,
                Step {
                    step,
                    provider_title: PROVIDER_TITLE,
                    secret_values: &secrets,
                },
            )
            .await
            {
                Ok(answer) => return Ok(answer),
                Err(failure) => failure,
            };
            match failure.status_code {
                Some(429) => {
                    self.rate_limited = true;
                    if rate_limit_waits < 1 && self.can_wait(CURSOR_RATE_LIMIT_WAIT_MS) {
                        rate_limit_waits += 1;
                        self.pacing.sleep(CURSOR_RATE_LIMIT_WAIT_MS).await;
                        continue;
                    }
                }
                Some(status)
                    if status >= 500
                        && server_error_waits < 1
                        && self.can_wait(SERVER_ERROR_WAIT_MS) =>
                {
                    server_error_waits += 1;
                    self.pacing.sleep(SERVER_ERROR_WAIT_MS).await;
                    continue;
                }
                _ => {}
            }
            return Err(explain(failure, step));
        }
    }

    /// The team's members, removed ones included (`listMembers`).
    ///
    /// # Errors
    ///
    /// Cursor's refusal.
    pub async fn list_members(&mut self) -> Result<Vec<CursorMember>, LlmProviderError> {
        let response = self
            .request(
                Method::GET,
                "/teams/members",
                None,
                "team members request",
                CURSOR_OTHER_REQUEST_SPACING_MS,
            )
            .await?;
        Ok(read_array(response.get("teamMembers"))
            .iter()
            .map(|member| CursorMember {
                email: read_text(member.get("email")),
                is_removed: member.get("isRemoved") == Some(&Value::Bool(true)),
            })
            .collect())
    }

    /// One page of the team's usage events between two instants, both included, newest first
    /// (`getUsageEventsPage`).
    ///
    /// # Errors
    ///
    /// Cursor's refusal.
    pub async fn usage_events_page(
        &mut self,
        start_ms: i64,
        end_ms: i64,
        page: u64,
    ) -> Result<UsageEventsPage, LlmProviderError> {
        let body = json!({
            "startDate": start_ms,
            "endDate": end_ms,
            "page": page,
            "pageSize": CURSOR_EVENTS_PAGE_SIZE,
        });
        let response = self
            .request(
                Method::POST,
                "/teams/filtered-usage-events",
                Some(&body),
                "usage events request",
                CURSOR_EVENTS_REQUEST_SPACING_MS,
            )
            .await?;
        let pagination = read_object(response.get("pagination"));
        let total = read_count(response.get("totalUsageEventsCount")).round() as u64;
        let num_pages = read_count(pagination.get("numPages")).round() as u64;
        let from_total = total.div_ceil(CURSOR_EVENTS_PAGE_SIZE);
        let from_next = if pagination.get("hasNextPage") == Some(&Value::Bool(true)) {
            page + 1
        } else {
            1
        };
        Ok(UsageEventsPage {
            events: read_array(response.get("usageEvents"))
                .iter()
                .map(|event| read_object(Some(event)))
                .collect(),
            total,
            pages: 1
                .max(if num_pages > 0 { num_pages } else { from_total })
                .max(from_next),
        })
    }

    /// The lowercased emails of the members active on any day between two instants, page by page
    /// (`listActiveEmails`): `complete` false when the team has more members than the pages hold.
    ///
    /// # Errors
    ///
    /// Cursor's refusal.
    pub async fn list_active_emails(
        &mut self,
        start_ms: i64,
        end_ms: i64,
    ) -> Result<(HashSet<String>, bool), LlmProviderError> {
        let mut active = HashSet::new();
        for page in 1..=MAX_DAILY_USAGE_PAGES {
            let body = json!({
                "startDate": start_ms,
                "endDate": end_ms,
                "page": page,
                "pageSize": CURSOR_DAILY_USAGE_PAGE_SIZE,
            });
            let response = self
                .request(
                    Method::POST,
                    "/teams/daily-usage-data",
                    Some(&body),
                    "daily usage request",
                    CURSOR_OTHER_REQUEST_SPACING_MS,
                )
                .await?;
            for row in read_array(response.get("data")) {
                let row = read_object(Some(row));
                let email = read_text(row.get("email")).to_lowercase();
                if !email.is_empty() && is_active_day(&row) {
                    active.insert(email);
                }
            }
            let pagination = read_object(response.get("pagination"));
            let total_pages = read_count(pagination.get("totalPages"));
            if pagination.get("hasNextPage") != Some(&Value::Bool(true))
                || (total_pages > 0.0 && (page as f64) >= total_pages)
            {
                return Ok((active, true));
            }
        }
        Ok((active, false))
    }
}

/// A member's day counts as active when Cursor says so (`isActive`) - or, in an answer without
/// it, when it shows any use (`isActiveDay`).
pub fn is_active_day(row: &Map<String, Value>) -> bool {
    if let Some(Value::Bool(active)) = row.get("isActive") {
        return *active;
    }
    [
        "agentRequests",
        "chatRequests",
        "composerRequests",
        "cmdkUsages",
        "totalApplies",
        "totalTabsAccepted",
        "bugbotUsages",
    ]
    .iter()
    .any(|key| read_count(row.get(*key)) > 0.0)
}

/// The start of `at`'s hour (`startOfHour`).
pub fn start_of_hour(at: DateTime<Utc>) -> DateTime<Utc> {
    let ms = at.timestamp_millis().div_euclid(HOUR_MS) * HOUR_MS;
    DateTime::from_timestamp_millis(ms).unwrap_or(at)
}

fn at_ms(ms: i64) -> DateTime<Utc> {
    DateTime::from_timestamp_millis(ms).unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
}

/// Ranges as one list: clipped, merged where they touch, newest first (`mergeWindows`).
pub fn merge_windows(windows: &[UsageWindow], bounds: Option<UsageWindow>) -> Vec<UsageWindow> {
    let mut clipped: Vec<UsageWindow> = windows
        .iter()
        .map(|window| match bounds {
            Some(bounds) => UsageWindow {
                start_day: window.start_day.max(bounds.start_day),
                end_day: window.end_day.min(bounds.end_day),
            },
            None => *window,
        })
        .filter(|window| window.end_day > window.start_day)
        .collect();
    clipped.sort_by_key(|window| window.start_day);
    let mut merged: Vec<UsageWindow> = Vec::new();
    for window in clipped {
        if let Some(last) = merged.last_mut() {
            if window.start_day <= last.end_day {
                if window.end_day > last.end_day {
                    last.end_day = window.end_day;
                }
                continue;
            }
        }
        merged.push(window);
    }
    merged.reverse();
    merged
}

/// The ranges with a read part taken out (`subtractWindow`).
pub fn subtract_window(windows: &[UsageWindow], cut: UsageWindow) -> Vec<UsageWindow> {
    let mut left = Vec::new();
    for window in windows {
        let overlaps = cut.start_day < window.end_day
            && cut.end_day > window.start_day
            && cut.end_day > cut.start_day;
        if !overlaps {
            left.push(*window);
            continue;
        }
        if window.start_day < cut.start_day {
            left.push(UsageWindow {
                start_day: window.start_day,
                end_day: cut.start_day,
            });
        }
        if cut.end_day < window.end_day {
            left.push(UsageWindow {
                start_day: cut.end_day,
                end_day: window.end_day,
            });
        }
    }
    merge_windows(&left, None)
}

/// The ranges a state keeps still to read (`readPendingWindows`).
pub fn read_pending_windows(pending: &[PendingWindow]) -> Vec<UsageWindow> {
    pending
        .iter()
        .filter_map(|range| {
            Some(UsageWindow {
                start_day: parse_time(&range.start)?,
                end_day: parse_time(&range.end)?,
            })
        })
        .collect()
}

/// `"YYYY-MM-DD"` of a UTC day (`toIsoDate`).
pub fn to_iso_date(at: DateTime<Utc>) -> String {
    start_of_utc_day(at).format("%Y-%m-%d").to_string()
}

/// What the next read covers, from where the last one got to (`CursorReadPlan`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadPlan {
    /// What this read reads: the newest range still to read.
    pub window: UsageWindow,
    /// Every range still to read, newest first; the window is the first.
    pub pending: Vec<UsageWindow>,
    /// The end of the newest hour queued so far.
    pub queued_through: DateTime<Utc>,
    /// The last UTC day queued to be read again once over (ISO).
    pub settled_day: Option<String>,
    /// Whether this read counts the team's people.
    pub count_members: bool,
    /// The UTC day of the read (`YYYY-MM-DD`).
    pub today: String,
}

/// What the next read covers (`plan`). Pure: the runner plans with it before the read, and the
/// read plans again with the same now to know what is left after it.
pub fn plan(now: DateTime<Utc>, state: &PullState, backfill_days: i64) -> ReadPlan {
    let end = start_of_hour(now);
    let today = start_of_utc_day(now);
    let earliest = add_days(today, -(backfill_days.max(1) - 1));
    let queued_through = state.window_end.as_deref().and_then(parse_time);
    let mut pending = read_pending_windows(&state.pending_windows);
    match queued_through {
        Some(through) if through <= end && through >= earliest => {
            if through < end {
                pending.push(UsageWindow {
                    start_day: through - chrono::Duration::hours(CURSOR_REREAD_HOURS),
                    end_day: end,
                });
            }
        }
        // Never read, or nothing it read is still kept: every day again.
        _ => {
            pending = vec![UsageWindow {
                start_day: earliest,
                end_day: end,
            }];
        }
    }
    // Yesterday, once more, when Cursor has had the time to settle it.
    let yesterday = add_days(today, -1);
    let settled = state.settled_day.as_deref().and_then(parse_time);
    let mut settled_day = settled.map(iso);
    if now >= today + chrono::Duration::hours(CURSOR_SETTLE_AFTER_HOURS)
        && yesterday >= earliest
        && settled.is_none_or(|settled| settled < yesterday)
    {
        pending.push(UsageWindow {
            start_day: yesterday,
            end_day: today,
        });
        settled_day = Some(iso(yesterday));
    }
    let bounds = UsageWindow {
        start_day: earliest,
        end_day: end,
    };
    let mut pending: Vec<UsageWindow> = merge_windows(&pending, Some(bounds))
        .into_iter()
        .take(MAX_PENDING_WINDOWS)
        .collect();
    if pending.is_empty() {
        // Everything is read: "Read now" reads the last few hours again.
        pending = merge_windows(
            &[UsageWindow {
                start_day: end - chrono::Duration::hours(CURSOR_REREAD_HOURS),
                end_day: end,
            }],
            Some(bounds),
        );
    }
    ReadPlan {
        window: pending.first().copied().unwrap_or(UsageWindow {
            start_day: end,
            end_day: end,
        }),
        pending,
        queued_through: end,
        settled_day,
        count_members: state.members_day.as_deref() != Some(to_iso_date(now).as_str()),
        today: to_iso_date(now),
    }
}

/// The added-up records of a read, by hour, model, person and service account.
type Records = BTreeMap<(i64, String, String, String), UsageRecord>;

/// Adds events to records (`addEvents`): an event's input counts its cache reads and writes; its
/// cost is what Cursor charged for it (`chargedCents`), or the model's cost when the event has
/// no charge. Events outside `range` (epoch ms, `[start, end)`), or with no time, are left out
/// and counted.
pub fn add_events(
    records: &mut Records,
    events: &[Map<String, Value>],
    range: Option<(i64, i64)>,
) -> usize {
    let mut skipped = 0;
    for event in events {
        let time = match event.get("timestamp") {
            Some(Value::Number(number)) => number.as_f64().unwrap_or(f64::NAN),
            other => {
                let text = read_text(other);
                if text.is_empty() {
                    f64::NAN
                } else {
                    text.parse::<f64>().unwrap_or(f64::NAN)
                }
            }
        };
        let outside = range.is_some_and(|(start, end)| time < start as f64 || time >= end as f64);
        if !time.is_finite() || time <= 0.0 || outside {
            skipped += 1;
            continue;
        }
        let hour = (time as i64).div_euclid(HOUR_MS) * HOUR_MS;
        let model = read_text(event.get("model"));
        let person = read_text(event.get("userEmail"));
        let service_account = read_text(event.get("serviceAccountName"));
        let api_key = if service_account.is_empty() {
            read_text(event.get("serviceAccountId"))
        } else {
            service_account
        };
        let tokens = read_object(event.get("tokenUsage"));
        let cache_read = read_count(tokens.get("cacheReadTokens"));
        let cache_write = read_count(tokens.get("cacheWriteTokens"));
        let cents = match event.get("chargedCents") {
            Some(Value::Number(number)) if number.as_f64().is_some_and(f64::is_finite) => {
                read_count(event.get("chargedCents"))
            }
            _ => read_count(tokens.get("totalCents")),
        };
        let record = records
            .entry((hour, model.clone(), person.clone(), api_key.clone()))
            .or_insert_with(|| UsageRecord {
                day: at_ms(hour),
                model,
                person,
                project: String::new(),
                api_key,
                input_tokens: 0.0,
                output_tokens: 0.0,
                cache_read_tokens: 0.0,
                cache_write_tokens: 0.0,
                requests: Some(0.0),
                cost_usd: Some(0.0),
            });
        record.input_tokens += read_count(tokens.get("inputTokens")) + cache_read + cache_write;
        record.output_tokens += read_count(tokens.get("outputTokens"));
        record.cache_read_tokens += cache_read;
        record.cache_write_tokens += cache_write;
        record.requests = Some(record.requests.unwrap_or(0.0) + 1.0);
        record.cost_usd = Some(record.cost_usd.unwrap_or(0.0) + cents / 100.0);
    }
    skipped
}

/// Merges one set of added-up records into another (`mergeRecords`).
fn merge_records(into: &mut Records, from: Records) {
    for (key, record) in from {
        match into.get_mut(&key) {
            None => {
                into.insert(key, record);
            }
            Some(existing) => {
                existing.input_tokens += record.input_tokens;
                existing.output_tokens += record.output_tokens;
                existing.cache_read_tokens += record.cache_read_tokens;
                existing.cache_write_tokens += record.cache_write_tokens;
                existing.requests =
                    Some(existing.requests.unwrap_or(0.0) + record.requests.unwrap_or(0.0));
                existing.cost_usd =
                    Some(existing.cost_usd.unwrap_or(0.0) + record.cost_usd.unwrap_or(0.0));
            }
        }
    }
}

/// Added-up records, their cost rounded the way it was charged (`recordsOf`).
fn records_of(records: Records) -> Vec<UsageRecord> {
    records
        .into_values()
        .map(|mut record| {
            record.cost_usd = Some((record.cost_usd.unwrap_or(0.0) * 1e8).round() / 1e8);
            record
        })
        .collect()
}

/// Usage events added up (`toRecords`): the records and how many events were left out.
pub fn to_records(
    events: &[Map<String, Value>],
    range: Option<(i64, i64)>,
) -> (Vec<UsageRecord>, usize) {
    let mut records = Records::new();
    let skipped = add_events(&mut records, events, range);
    (records_of(records), skipped)
}

/// `YYYY-MM-DDTHH:00 UTC` (`formatHour`).
fn format_hour(ms: i64) -> String {
    format!("{}:00 UTC", &iso(at_ms(ms))[..13])
}

/// What a read of a range brought in (`CursorEventsRead`).
#[derive(Debug, Clone, PartialEq)]
pub struct EventsRead {
    /// The records of the pieces read in full.
    pub records: Vec<UsageRecord>,
    /// `[covered_start, window end)` was read in full.
    pub covered_start: DateTime<Utc>,
    /// The whole window was read.
    pub complete: bool,
    /// What the person should know.
    pub warnings: Vec<String>,
}

/// A range's usage events, newest first, a piece at a time (`readEvents`). A piece counts once
/// every page of it is read and Cursor's total stayed the same while they were (an event arriving
/// mid-way shifts the pages: the piece is read again, once). The bounds end the read between
/// pieces; a failure after some pieces ends it there too, but a refused key - or a failure before
/// anything was read - is the read's failure.
///
/// # Errors
///
/// A refused key, or a failure before anything was read.
pub async fn read_events(
    client: &mut CursorAdminClient<'_>,
    window: UsageWindow,
    max_requests: usize,
    deadline_ms: i64,
    pacing: &dyn Pacing,
) -> Result<EventsRead, LlmProviderError> {
    let mut warnings = Vec::new();
    let mut records = Records::new();
    let window_start = window.start_day.timestamp_millis();
    let window_end = window.end_day.timestamp_millis();
    let mut piece_end = window_end;
    let mut piece_hours = ((piece_end - window_start) as f64 / HOUR_MS as f64)
        .ceil()
        .clamp(1.0, CURSOR_MAX_PIECE_HOURS as f64) as i64;
    let mut rereads_left = 1;
    let mut skipped = 0;
    // Whether a failure stops the read here, or is the read's.
    let stop_or_fail = |failure: LlmProviderError, piece_end: i64, warnings: &mut Vec<String>| {
        if matches!(
            failure.kind,
            FailureKind::Authentication | FailureKind::Permission
        ) || piece_end == window_end
        {
            return Err(failure);
        }
        warnings.push(format!(
            "The read stopped at {} and goes on in a minute: {}",
            format_hour(piece_end),
            failure.message
        ));
        Ok(())
    };
    'pieces: while piece_end > window_start {
        if client.request_count() >= max_requests || pacing.now_ms() >= deadline_ms {
            break;
        }
        let piece_start = window_start.max(piece_end - piece_hours * HOUR_MS);
        // Both of Cursor's bounds are inclusive.
        let (start_ms, end_ms) = (piece_start, piece_end - 1);
        let first = match client.usage_events_page(start_ms, end_ms, 1).await {
            Ok(first) => first,
            Err(failure) => {
                stop_or_fail(failure, piece_end, &mut warnings)?;
                break;
            }
        };
        let piece_span = ((piece_end - piece_start) as f64 / HOUR_MS as f64).ceil() as i64;
        if first.pages > CURSOR_MAX_PAGES_PER_PIECE && piece_span > 1 {
            // A busy stretch: shorter pieces, so each fits in a read.
            piece_hours = ((piece_span as f64 * CURSOR_MAX_PAGES_PER_PIECE as f64)
                / first.pages as f64)
                .floor()
                .max(1.0) as i64;
            continue;
        }
        if first.pages > CURSOR_MAX_PAGES_PER_HOUR {
            warnings.push(format!(
                "Cursor reported {} requests in the hour from {}, more than a read takes in, so that hour was left out.",
                first.total,
                format_hour(piece_start)
            ));
            piece_end = piece_start;
            continue;
        }
        let left = max_requests.saturating_sub(client.request_count());
        if usize::try_from(first.pages - 1).unwrap_or(usize::MAX) > left {
            // Not enough requests left for the rest of it: the next read's.
            break;
        }
        // The piece's own records: kept only once all of it is read.
        let mut piece = Records::new();
        let piece_range = Some((piece_start, piece_end));
        let mut piece_skipped = add_events(&mut piece, &first.events, piece_range);
        let mut changed = false;
        for page in 2..=first.pages {
            if pacing.now_ms() >= deadline_ms {
                break 'pieces;
            }
            let next = match client.usage_events_page(start_ms, end_ms, page).await {
                Ok(next) => next,
                Err(failure) => {
                    stop_or_fail(failure, piece_end, &mut warnings)?;
                    break 'pieces;
                }
            };
            if next.total != first.total {
                changed = true;
                break;
            }
            piece_skipped += add_events(&mut piece, &next.events, piece_range);
        }
        if changed {
            if rereads_left > 0 {
                rereads_left -= 1;
                continue;
            }
            warnings.push(format!(
                "Cursor's events for the hours to {} kept changing while they were read; they are read again in a minute.",
                format_hour(piece_end)
            ));
            break;
        }
        merge_records(&mut records, piece);
        skipped += piece_skipped;
        piece_end = piece_start;
        if first.pages <= CURSOR_MAX_PAGES_PER_PIECE / 4 && piece_hours < CURSOR_MAX_PIECE_HOURS {
            piece_hours = (piece_hours * 2).min(CURSOR_MAX_PIECE_HOURS);
        }
    }
    if skipped > 0 {
        warnings.push(format!(
            "{skipped} usage events had no time in the hours they were asked for, and were left out."
        ));
    }
    Ok(EventsRead {
        records: records_of(records),
        covered_start: at_ms(piece_end),
        complete: piece_end <= window_start,
        warnings,
    })
}

/// The team's people (`CursorPeople`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct People {
    /// The members who are not removed.
    pub members: usize,
    /// Those of them active in the past days, when that was read.
    pub active_members: Option<usize>,
    /// Both were read: the day's count is done.
    pub counted: bool,
}

/// The team's members who are not removed, and those of them Cursor marks active on any of the
/// [`CURSOR_ACTIVE_DAYS`] UTC days before today (`countPeople`). A key the members request
/// refuses fails the read; anything else the people cannot be counted for is a warning, and they
/// are counted next time.
///
/// # Errors
///
/// A refused key.
pub async fn count_people(
    client: &mut CursorAdminClient<'_>,
    now: DateTime<Utc>,
    warnings: &mut Vec<String>,
) -> Result<Option<People>, LlmProviderError> {
    let listed = match client.list_members().await {
        Ok(listed) => listed,
        Err(failure)
            if matches!(
                failure.kind,
                FailureKind::Authentication | FailureKind::Permission
            ) =>
        {
            return Err(failure)
        }
        Err(failure) => {
            warnings.push(format!(
                "The team's members could not be read: {}",
                failure.message
            ));
            return Ok(None);
        }
    };
    let members: Vec<&CursorMember> = listed.iter().filter(|member| !member.is_removed).collect();
    let emails: HashSet<String> = members
        .iter()
        .map(|member| member.email.to_lowercase())
        .filter(|email| !email.is_empty())
        .collect();
    let today = start_of_utc_day(now).timestamp_millis();
    match client
        .list_active_emails(today - CURSOR_ACTIVE_DAYS * DAY_MS, today - 1)
        .await
    {
        Ok((active, complete)) => {
            if !complete {
                warnings.push(format!(
                    "Only the first {CURSOR_MAX_DAILY_USAGE_MEMBERS} members' days were read, so some members who use Cursor may not be counted."
                ));
            }
            Ok(Some(People {
                members: members.len(),
                active_members: Some(
                    emails
                        .iter()
                        .filter(|email| active.contains(*email))
                        .count(),
                ),
                counted: true,
            }))
        }
        Err(failure) => {
            warnings.push(format!(
                "How many members used Cursor could not be read: {}",
                failure.message
            ));
            Ok(Some(People {
                members: members.len(),
                active_members: None,
                counted: false,
            }))
        }
    }
}

/// What a read of a Cursor team brought in: its records by the hour, what it covered, whether it
/// covered all it planned, where the next read resumes, and its people.
#[derive(Debug, Clone, PartialEq)]
pub struct CursorFetch {
    /// The records, by the hour.
    pub records: Vec<UsageRecord>,
    /// The requests the read made.
    pub request_count: usize,
    /// What the person should know.
    pub warnings: Vec<String>,
    /// The part of the window it read in full: only that part is written.
    pub covered_window: UsageWindow,
    /// Whether nothing is left to read.
    pub complete: bool,
    /// Where the next read resumes.
    pub next_state: PullState,
    /// The team's members, when this read counted them.
    pub members: Option<usize>,
    /// How many of them used Cursor in the past days, when counted.
    pub active_members: Option<usize>,
}

/// A read of the window the plan gives (`fetchUsage`): the people first, once a day, so a
/// refused key fails before any usage is asked for; then the window's hours, newest first.
///
/// # Errors
///
/// A refused key, or a failure before anything was read.
pub async fn fetch_usage(
    transport: &dyn ConnectorTransport,
    settings: &Settings,
    state: &PullState,
    now: DateTime<Utc>,
    pacing: &dyn Pacing,
    timeout: Option<Duration>,
) -> Result<CursorFetch, LlmProviderError> {
    let deadline_ms = pacing.now_ms() + CURSOR_READ_MAX_DURATION_MS;
    let plan = plan(now, state, CURSOR_BACKFILL_DAYS);
    let mut client = CursorAdminClient::new(
        transport,
        &settings.secret_text("apiKey"),
        timeout,
        pacing,
        Some(deadline_ms),
    )
    .map_err(|message| {
        LlmProviderError::new(&message, FailureKind::Settings, &settings.secret_values())
    })?;
    let mut warnings = Vec::new();
    let people = if plan.count_members {
        count_people(&mut client, now, &mut warnings).await?
    } else {
        None
    };
    // Whole hours: records are kept by the hour they belong to.
    let hours = UsageWindow {
        start_day: start_of_hour(plan.window.start_day),
        end_day: start_of_hour(plan.window.end_day),
    };
    let read = read_events(
        &mut client,
        hours,
        CURSOR_READ_MAX_REQUESTS,
        deadline_ms,
        pacing,
    )
    .await?;
    warnings.extend(read.warnings);
    let covered = UsageWindow {
        start_day: read.covered_start,
        end_day: hours.end_day,
    };
    let left = subtract_window(&plan.pending, covered);
    let members_day = if people.is_some_and(|people| people.counted) {
        Some(plan.today.clone())
    } else {
        state.members_day.clone()
    };
    Ok(CursorFetch {
        records: read.records,
        request_count: client.request_count(),
        warnings,
        covered_window: covered,
        complete: left.is_empty(),
        next_state: PullState {
            window_end: Some(iso(plan.queued_through)),
            pending_windows: left
                .iter()
                .map(|range| PendingWindow {
                    start: iso(range.start_day),
                    end: iso(range.end_day),
                })
                .collect(),
            settled_day: plan.settled_day,
            members_day,
            ..PullState::default()
        },
        members: people.map(|people| people.members),
        active_members: people.and_then(|people| people.active_members),
    })
}

/// A small real read (`testConnection`): the key reads the team (its members), and the team's
/// last 7 days of usage - added up when they fit in [`CURSOR_TEST_MAX_PAGES`] pages, else counted:
/// Cursor gives the total of a range with its first page. Never fails: a failure is a result with
/// status `fail`.
pub async fn test_connection(
    settings: &Settings,
    transport: &dyn ConnectorTransport,
    now: DateTime<Utc>,
    timeout: Option<Duration>,
    pacing: &dyn Pacing,
) -> TestResult {
    let started = std::time::Instant::now();
    let elapsed = || u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let provider = settings.provider.as_str();
    let secrets = settings.secret_values();
    let mut client = match CursorAdminClient::new(
        transport,
        &settings.secret_text("apiKey"),
        timeout,
        pacing,
        None,
    ) {
        Ok(client) => client,
        Err(message) => {
            return from_error(
                provider,
                &TestFailure::Settings(message),
                &secrets,
                elapsed(),
            )
        }
    };
    let read = async {
        let members = client
            .list_members()
            .await?
            .iter()
            .filter(|member| !member.is_removed)
            .count();
        let (start_ms, end_ms) = (
            now.timestamp_millis() - LLM_CONNECTION_TEST_DAYS * DAY_MS,
            now.timestamp_millis(),
        );
        let first = client.usage_events_page(start_ms, end_ms, 1).await?;
        if first.pages <= CURSOR_TEST_MAX_PAGES {
            let mut events = first.events.clone();
            for page in 2..=first.pages {
                events.extend(
                    client
                        .usage_events_page(start_ms, end_ms, page)
                        .await?
                        .events,
                );
            }
            return Ok::<_, LlmProviderError>((members, None, events));
        }
        Ok((members, Some(first.total), Vec::new()))
    };
    match read.await {
        Ok((members, None, events)) => {
            let mut result = from_usage(
                provider,
                &to_records(&events, None).0,
                LLM_CONNECTION_TEST_DAYS,
                elapsed(),
            );
            if let Some(counts) = result.counts.as_mut() {
                counts.members = Some(members);
            }
            result
        }
        // A busy team: its requests counted, not added up.
        Ok((members, Some(total), _)) => TestResult {
            provider: provider.to_string(),
            status: if total > 0 {
                TestStatus::Pass
            } else {
                TestStatus::Warn
            },
            message: format!(
                "Connected. Found {total} requests in the last {LLM_CONNECTION_TEST_DAYS} days."
            ),
            failure_kind: None,
            counts: Some(TestCounts {
                days: LLM_CONNECTION_TEST_DAYS,
                requests: Some(total as f64),
                members: Some(members),
                ..TestCounts::default()
            }),
            duration_ms: elapsed(),
        },
        Err(error) => from_error(provider, &TestFailure::Provider(error), &secrets, elapsed()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        parse_time(text).unwrap_or_default()
    }

    fn window(start: &str, end: &str) -> UsageWindow {
        UsageWindow {
            start_day: at(start),
            end_day: at(end),
        }
    }

    #[test]
    fn ranges_are_clipped_merged_where_they_touch_and_newest_first() {
        let merged = merge_windows(
            &[
                window("2026-10-19T10:00:00Z", "2026-10-19T12:00:00Z"),
                window("2026-10-19T12:00:00Z", "2026-10-19T13:00:00Z"),
                window("2026-10-18T00:00:00Z", "2026-10-18T05:00:00Z"),
                window("2026-10-17T00:00:00Z", "2026-10-17T01:00:00Z"),
            ],
            Some(window("2026-10-17T00:30:00Z", "2026-10-19T12:30:00Z")),
        );
        assert_eq!(
            merged,
            vec![
                window("2026-10-19T10:00:00Z", "2026-10-19T12:30:00Z"),
                window("2026-10-18T00:00:00Z", "2026-10-18T05:00:00Z"),
                window("2026-10-17T00:30:00Z", "2026-10-17T01:00:00Z"),
            ]
        );
        // A cut in the middle leaves both sides; one that misses leaves the range.
        assert_eq!(
            subtract_window(
                &[window("2026-10-19T00:00:00Z", "2026-10-19T10:00:00Z")],
                window("2026-10-19T03:00:00Z", "2026-10-19T04:00:00Z")
            ),
            vec![
                window("2026-10-19T04:00:00Z", "2026-10-19T10:00:00Z"),
                window("2026-10-19T00:00:00Z", "2026-10-19T03:00:00Z"),
            ]
        );
        assert_eq!(
            subtract_window(
                &[window("2026-10-19T00:00:00Z", "2026-10-19T10:00:00Z")],
                window("2026-10-20T00:00:00Z", "2026-10-20T01:00:00Z")
            ),
            vec![window("2026-10-19T00:00:00Z", "2026-10-19T10:00:00Z")]
        );
    }

    #[test]
    fn a_plan_never_queues_more_than_eight_ranges_nor_before_the_backfill() {
        let pending: Vec<PendingWindow> = (0..12)
            .map(|day| PendingWindow {
                start: format!("2026-10-{:02}T00:00:00.000Z", day + 1),
                end: format!("2026-10-{:02}T01:00:00.000Z", day + 1),
            })
            .collect();
        let state = PullState {
            window_end: Some("2026-10-19T15:00:00.000Z".to_string()),
            settled_day: Some("2026-10-18T00:00:00.000Z".to_string()),
            pending_windows: pending,
            ..PullState::default()
        };
        let planned = plan(at("2026-10-19T15:30:00Z"), &state, 30);
        assert_eq!(planned.pending.len(), 8);
        // The newest first.
        assert_eq!(
            planned.window,
            window("2026-10-12T00:00:00Z", "2026-10-12T01:00:00Z")
        );
        // A last read older than the backfill reads every day again.
        let stale = PullState {
            window_end: Some("2026-08-01T00:00:00.000Z".to_string()),
            ..PullState::default()
        };
        assert_eq!(
            plan(at("2026-10-19T15:30:00Z"), &stale, 30).pending,
            vec![window("2026-09-20T00:00:00Z", "2026-10-19T15:00:00Z")]
        );
    }

    #[test]
    fn a_days_activity_is_cursors_word_or_any_use_it_shows() {
        let row = |value: serde_json::Value| value.as_object().cloned().unwrap_or_default();
        assert!(is_active_day(&row(json!({ "isActive": true }))));
        assert!(!is_active_day(&row(
            json!({ "isActive": false, "chatRequests": 4 })
        )));
        assert!(is_active_day(&row(json!({ "totalTabsAccepted": 2 }))));
        assert!(!is_active_day(&row(json!({ "chatRequests": 0 }))));
        assert_eq!(
            read_reason(Some(
                r#"{"error":"Forbidden","message":"Enterprise access required"}"#
            )),
            "Enterprise access required"
        );
        assert_eq!(
            read_reason(Some(r#"{"error":"Unauthorized"}"#)),
            "Unauthorized"
        );
        assert_eq!(read_reason(Some("not json")), "");
        assert_eq!(
            format_hour(at("2026-10-19T14:00:00Z").timestamp_millis()),
            "2026-10-19T14:00 UTC"
        );

        // merge_records sums overlapping keys across batches and records_of rounds cost_usd
        let mut a = Records::new();
        let mut b = Records::new();
        let rec = UsageRecord {
            day: at("2026-10-19T00:00:00Z"),
            model: "claude".to_string(),
            person: "u1".to_string(),
            project: "proj".to_string(),
            api_key: "k".to_string(),
            input_tokens: 100.0,
            output_tokens: 50.0,
            cache_read_tokens: 10.0,
            cache_write_tokens: 5.0,
            requests: Some(2.0),
            cost_usd: Some(0.123456789),
        };
        let k1 = (
            1i64,
            "claude".to_string(),
            "u1".to_string(),
            "proj".to_string(),
        );
        let k2 = (
            2i64,
            "claude".to_string(),
            "u1".to_string(),
            "proj".to_string(),
        );
        a.insert(k1.clone(), rec.clone());
        b.insert(k1.clone(), rec.clone());
        b.insert(k2, rec);
        merge_records(&mut a, b);
        assert_eq!(a.len(), 2);
        assert_eq!(a[&k1].input_tokens, 200.0);
        assert_eq!(a[&k1].requests, Some(4.0));
        let out = records_of(a);
        assert_eq!(out.len(), 2);
    }
}

#[cfg(test)]
#[path = "cursor_coverage_tests.rs"]
mod coverage_tests;
