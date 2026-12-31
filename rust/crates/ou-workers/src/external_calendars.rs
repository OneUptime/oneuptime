//! Reads the calendars from outside a project drawn on its maintenance calendar (Scheduled
//! Maintenance > Settings > Calendar Settings), and keeps what they hold: Node's
//! `ExternalCalendarRefresher`, `ExternalCalendarFetch` and the events' `replaceEventsOfCalendar`.
//!
//! The `ScheduledMaintenance:RefreshExternalCalendars` job runs every minute and reads each enabled
//! calendar whose next read is due, oldest first, batch after batch until none is left or the
//! run's time is up; Read now on Calendar Settings reads one at once. Either way a calendar is
//! first claimed - its next read moved past the read, in one compare-and-set - so of two readers
//! that reach it together, one reads it.
//!
//! A read: the link is fetched through the outbound address checks ([`fetch_calendar`]), its events
//! are worked out (`ou-ical`) and replace the old ones in one transaction; then what happened is
//! written on the calendar - when, how many events, or why it failed - with the next read one
//! refresh interval on, at least an hour on after a failure. A failed read keeps the events of the
//! last good one, so a calendar that is down for an hour does not empty the maintenance calendar
//! meanwhile. A calendar whose text and window are the same as at its last read is not worked out
//! and written again.

use crate::execution::JobDeadline;
use axum::http::{header, HeaderMap, HeaderValue, Method};
use chrono::{DateTime, Duration as Span, NaiveTime, SecondsFormat, Utc};
use ou_config::{should_block_private_addresses, EnvSource};
use ou_crypto::read_stored_value;
use ou_http_kit::{
    outbound_user_agent, send_pinned_request, HttpClientError, RetryConfig, SsrfError, SsrfPolicy,
};
use ou_ical::{CalendarError, CalendarEvent, CalendarEvents, Limits, Window};
use ou_runtime::job_failures::one_failed;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::collections::HashSet;
use std::fmt;
use std::net::IpAddr;
use std::time::{Duration, Instant};
use url::Url;
use uuid::Uuid;

/// The largest calendar file read, once decompressed: 5 MiB (`EXTERNAL_CALENDAR_MAX_BYTES`).
pub const MAX_CALENDAR_BYTES: usize = 5 * 1024 * 1024;

/// How long one read of a link may take, redirects included
/// (`EXTERNAL_CALENDAR_FETCH_TIMEOUT_IN_MS`).
pub const FETCH_TIMEOUT: Duration = Duration::from_secs(20);

/// How many redirects a read follows, each address checked as the first was
/// (`EXTERNAL_CALENDAR_MAX_REDIRECTS`).
pub const MAX_REDIRECTS: usize = 3;

/// The window of events kept: this many days back, and this many ahead
/// (`EXTERNAL_CALENDAR_PAST_DAYS`, `EXTERNAL_CALENDAR_FUTURE_DAYS`).
pub const PAST_DAYS: i64 = 90;
/// See [`PAST_DAYS`].
pub const FUTURE_DAYS: i64 = 365;

/// Calendars asked for at a time.
const READ_BATCH_SIZE: usize = 20;

/// How long one run of the job goes on reading due calendars before it leaves the rest to the
/// next run a minute later. The read under way when the time is up is finished.
pub(crate) const READ_RUN_BUDGET: Duration = Duration::from_secs(45);

/// How long a claim holds a calendar: past it, a reader that died lets another read it.
const READ_LEASE_MINUTES: i64 = 5;

/// Read now waits this long after the last read began.
const READ_NOW_COOLDOWN_SECONDS: i64 = 30;

/// How often a link is read, in minutes: the choices the form offers.
const REFRESH_INTERVALS: [i32; 5] = [15, 30, 60, 360, 1440];

/// How often a calendar that does not say is read, in minutes.
const DEFAULT_REFRESH_INTERVAL: i32 = 60;

/// After a read that failed, the next one waits at least this long, in minutes: a link that
/// answers with something that cannot be read rarely changes within minutes.
const RETRY_AFTER_FAILURE: i32 = 60;

/// Rows per INSERT.
const INSERT_CHUNK_SIZE: usize = 500;

const ACCEPT: &str = "text/calendar, text/plain;q=0.9, */*;q=0.1";

/// Why a read of a link failed (Node's `ExternalCalendarReadError`), as it is stored on the
/// calendar: the Dashboard says each in its reader's language. None of them names the link, which
/// can be a secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CalendarReadError {
    /// The address answered 404 or 410: there is no calendar there.
    NotFound,
    /// It answered 401 or 403: the link needs a sign-in, or is no longer shared.
    AccessDenied,
    /// It answered with another error.
    ServerError,
    /// It could not be reached: no such host, or nothing answered.
    Unreachable,
    /// The address is one OneUptime may not read.
    NotAllowed,
    /// It did not answer in time.
    Timeout,
    /// The calendar is larger than [`MAX_CALENDAR_BYTES`].
    TooLarge,
    /// It redirected more than [`MAX_REDIRECTS`] times.
    TooManyRedirects,
    /// It answered with something that is not an iCalendar file.
    NotACalendar,
    /// The calendar took too long to work out.
    TooComplex,
}

impl CalendarReadError {
    /// As it is stored.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotFound => "NotFound",
            Self::AccessDenied => "AccessDenied",
            Self::ServerError => "ServerError",
            Self::Unreachable => "Unreachable",
            Self::NotAllowed => "NotAllowed",
            Self::Timeout => "Timeout",
            Self::TooLarge => "TooLarge",
            Self::TooManyRedirects => "TooManyRedirects",
            Self::NotACalendar => "NotACalendar",
            Self::TooComplex => "TooComplex",
        }
    }
}

impl From<CalendarError> for CalendarReadError {
    fn from(error: CalendarError) -> Self {
        match error {
            CalendarError::NotACalendar => Self::NotACalendar,
            CalendarError::TooComplex => Self::TooComplex,
        }
    }
}

/// A read that failed: why, and the HTTP status for an error the address answered with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CalendarReadFailure {
    /// Why.
    pub error: CalendarReadError,
    /// The status it answered with.
    pub http_status: Option<u16>,
}

impl From<CalendarReadError> for CalendarReadFailure {
    fn from(error: CalendarReadError) -> Self {
        Self {
            error,
            http_status: None,
        }
    }
}

/// Why Read now read nothing.
#[derive(Debug)]
pub enum ReadNowError {
    /// The calendar is not there.
    NotFound,
    /// The calendar is turned off.
    TurnedOff,
    /// It was read within the last half minute, or is being read: a link is not to be fetched
    /// over and over on a click.
    TooSoon,
    /// The database did not answer.
    Database(sqlx::Error),
}

impl fmt::Display for ReadNowError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => f.write_str("Calendar not found."),
            Self::TurnedOff => f.write_str("This calendar is turned off. Turn it on to read it."),
            Self::TooSoon => {
                f.write_str("This calendar was read a moment ago. Try again in a few seconds.")
            }
            Self::Database(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for ReadNowError {}

impl From<sqlx::Error> for ReadNowError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

/// How the server reads a project's links.
#[derive(Debug, Clone)]
pub struct LinkAccess {
    /// Which addresses it may read (Node's `DataSourceEgressGuard`).
    pub policy: SsrfPolicy,
    /// Who it says it is.
    pub user_agent: String,
}

impl LinkAccess {
    /// As `env` sets it: never loopback or a cloud metadata address, and a private address only
    /// where the server may reach its own network - which OneUptime Cloud, and a server told
    /// so, may not.
    pub fn from_env(env: &EnvSource, billing_enabled: bool) -> Self {
        let block_private = should_block_private_addresses(env, billing_enabled, &mut Vec::new());
        Self {
            policy: SsrfPolicy::egress(block_private),
            user_agent: outbound_user_agent(&env.app_version()),
        }
    }
}

/// The text of the calendar at `link`, one of a maintenance calendar or a holiday calendar: one
/// GET, and the redirects it answers with. Every address, a redirect's included, is looked up and
/// checked before anything is sent to it, and is the one connected to, so DNS cannot answer
/// differently a moment later - or, behind an outbound proxy, checked before the proxy is asked.
/// What the server said is never part of why it failed.
pub async fn fetch_calendar(
    link: &str,
    access: &LinkAccess,
) -> Result<String, CalendarReadFailure> {
    // One deadline for the whole read, redirects included.
    tokio::time::timeout(FETCH_TIMEOUT, follow(link, access))
        .await
        .unwrap_or(Err(CalendarReadFailure::from(CalendarReadError::Timeout)))
}

async fn follow(link: &str, access: &LinkAccess) -> Result<String, CalendarReadFailure> {
    let failed = CalendarReadFailure::from;
    let request = RetryConfig {
        max_attempts: 1,
        // The whole read's deadline comes first.
        request_timeout: FETCH_TIMEOUT * 2,
        max_response_bytes: MAX_CALENDAR_BYTES,
        ..RetryConfig::default()
    };
    let mut headers = HeaderMap::new();
    headers.insert(header::ACCEPT, HeaderValue::from_static(ACCEPT));
    if let Ok(user_agent) = HeaderValue::from_str(&access.user_agent) {
        headers.insert(header::USER_AGENT, user_agent);
    }
    let mut current = Url::parse(link).map_err(|_| failed(CalendarReadError::NotAllowed))?;
    for _ in 0..=MAX_REDIRECTS {
        // What the link itself shows is checked before its name is looked up: the answer is then
        // the same whether the name exists or not.
        if let Err(refusal) = access.policy.validate_url(current.as_str()) {
            return Err(failed(no_answer(&HttpClientError::Ssrf(refusal))));
        }
        let addresses = addresses_of(&current)
            .await
            .ok_or(failed(CalendarReadError::Unreachable))?;
        let answer = send_pinned_request(
            &access.policy,
            &request,
            Method::GET,
            current.as_str(),
            addresses,
            headers.clone(),
            None,
        )
        .await
        .map_err(|error| failed(no_answer(&error)))?;
        let status = answer.status.as_u16();
        let answered = |error| CalendarReadFailure {
            error,
            http_status: Some(status),
        };
        match status {
            301 | 302 | 303 | 307 | 308 => {
                let to = answer.headers.get(header::LOCATION);
                current = to
                    .and_then(|to| to.to_str().ok())
                    .and_then(|to| redirect_target(&current, to))
                    .ok_or(answered(CalendarReadError::ServerError))?;
            }
            200..=299 => return Ok(String::from_utf8_lossy(&answer.body).into_owned()),
            401 | 403 => return Err(answered(CalendarReadError::AccessDenied)),
            404 | 410 => return Err(answered(CalendarReadError::NotFound)),
            _ => return Err(answered(CalendarReadError::ServerError)),
        }
    }
    Err(failed(CalendarReadError::TooManyRedirects))
}

/// Why a calendar's server gave no answer to read.
fn no_answer(error: &HttpClientError) -> CalendarReadError {
    match error {
        HttpClientError::Ssrf(SsrfError::ResolutionFailed(_) | SsrfError::Unreachable)
        | HttpClientError::Transport(_) => CalendarReadError::Unreachable,
        HttpClientError::Ssrf(_) => CalendarReadError::NotAllowed,
        HttpClientError::ResponseTooLarge { .. } | HttpClientError::TooManyValues { .. } => {
            CalendarReadError::TooLarge
        }
    }
}

/// The addresses `url`'s host has; `None` when it has none, or could not be looked up.
async fn addresses_of(url: &Url) -> Option<Vec<IpAddr>> {
    let host = match url.host()? {
        url::Host::Ipv4(address) => return Some(vec![IpAddr::V4(address)]),
        url::Host::Ipv6(address) => return Some(vec![IpAddr::V6(address)]),
        url::Host::Domain(domain) => domain,
    };
    let port = url.port_or_known_default()?;
    let found = tokio::net::lookup_host((host, port)).await.ok()?;
    let mut addresses: Vec<IpAddr> = Vec::new();
    for address in found {
        if !addresses.contains(&address.ip()) {
            addresses.push(address.ip());
        }
    }
    (!addresses.is_empty()).then_some(addresses)
}

/// Where a redirect points, read against the address that answered: only http(s), and never with
/// credentials of its own.
fn redirect_target(from: &Url, location: &str) -> Option<Url> {
    let mut target = from.join(location.trim()).ok()?;
    let is_web = matches!(target.scheme(), "http" | "https");
    if location.trim().is_empty()
        || !is_web
        || !target.username().is_empty()
        || target.password().is_some()
    {
        return None;
    }
    target.set_fragment(None);
    Some(target)
}

/// The window of events kept, around `now`: whole days in UTC.
pub fn calendar_window(now: DateTime<Utc>) -> Window {
    let today = now.date_naive().and_time(NaiveTime::MIN).and_utc();
    Window {
        starts_at: today - Span::days(PAST_DAYS),
        ends_at: today + Span::days(FUTURE_DAYS + 1),
    }
}

/// Upper bound on how long parsing an external iCalendar payload may occupy a blocking thread.
const CALENDAR_PARSE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// What `work` makes of a calendar's text, on a thread of its own: a large calendar takes long
/// enough to hold up the requests beside it.
pub async fn work_out<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, CalendarError> + Send + 'static,
) -> Result<T, CalendarReadError> {
    tokio::time::timeout(CALENDAR_PARSE_TIMEOUT, tokio::task::spawn_blocking(work))
        .await
        .map_err(|_| CalendarReadError::TooComplex)?
        .map_err(|_| CalendarReadError::TooComplex)?
        .map_err(CalendarReadError::from)
}

/// What a read worked out from: the calendar's text, and the window's first day.
fn content_digest(text: &str, now: DateTime<Utc>) -> String {
    let window_start = calendar_window(now).starts_at;
    let mut digest = Sha256::new();
    digest.update(text.as_bytes());
    digest.update(b"\n");
    digest.update(window_start.to_rfc3339_opts(SecondsFormat::Millis, true));
    hex::encode(digest.finalize())
}

/// A calendar's refresh interval as one of the choices: a stored value that is not one (written
/// by hand through the API) reads as the nearest longer choice, or the longest.
fn refresh_interval(minutes: Option<i32>) -> i32 {
    let Some(minutes) = minutes else {
        return DEFAULT_REFRESH_INTERVAL;
    };
    let [.., longest] = REFRESH_INTERVALS;
    REFRESH_INTERVALS
        .into_iter()
        .find(|choice| minutes <= *choice)
        .unwrap_or(longest)
}

/// When the next read is due, after one at `read_at`.
fn next_read_at(read_at: DateTime<Utc>, minutes: Option<i32>, has_failed: bool) -> DateTime<Utc> {
    let interval = refresh_interval(minutes);
    let wait = if has_failed {
        interval.max(RETRY_AFTER_FAILURE)
    } else {
        interval
    };
    read_at + Span::minutes(i64::from(wait))
}

/// A calendar that is due, and when its next read was to be: what a claim compares.
type DueCalendar = (Uuid, Option<DateTime<Utc>>);

/// A calendar as Read now finds it: whether it is on, its next read and its last attempt.
type AskedCalendar = (Option<bool>, Option<DateTime<Utc>>, Option<DateTime<Utc>>);

/// A calendar's row as a read takes it: its project, link, refresh interval and last digest.
type CalendarRow = (Uuid, Option<String>, Option<i32>, Option<String>);

/// A calendar being read.
#[derive(Debug)]
struct ReadCalendar {
    project_id: Uuid,
    link: Option<String>,
    refresh_interval: Option<i32>,
    content_digest: Option<String>,
}

impl From<CalendarRow> for ReadCalendar {
    fn from((project_id, link, refresh_interval, content_digest): CalendarRow) -> Self {
        Self {
            project_id,
            link,
            refresh_interval,
            content_digest,
        }
    }
}

/// What the links, stored encrypted, are read with: the server's encryption secret, and the one
/// before it while it is being replaced.
#[derive(Clone, Default)]
pub struct LinkSecrets {
    /// The secret in use.
    pub current: String,
    /// The one before it.
    pub previous: Option<String>,
}

impl LinkSecrets {
    /// The secrets `env` gives.
    pub fn from_env(env: &EnvSource) -> Self {
        Self {
            current: env.encryption_secret_or_default(),
            previous: env.previous_encryption_secret(),
        }
    }

    /// A link as it was written.
    fn link(&self, stored: Option<&str>) -> String {
        let stored = stored.unwrap_or_default().trim();
        read_stored_value(stored, &self.current, self.previous.as_deref()).unwrap_or_default()
    }
}

impl fmt::Debug for LinkSecrets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LinkSecrets").finish_non_exhaustive()
    }
}

/// Reads the calendars drawn on the projects' maintenance calendars.
#[derive(Debug, Clone)]
pub struct ExternalCalendarReader {
    pool: PgPool,
    secrets: LinkSecrets,
    access: LinkAccess,
}

impl ExternalCalendarReader {
    /// A reader of the calendars in `pool`, whose links `secrets` decrypt and `access` fetches.
    pub fn new(pool: PgPool, secrets: LinkSecrets, access: LinkAccess) -> Self {
        Self {
            pool,
            secrets,
            access,
        }
    }

    /// Reads the calendars that are due, batch after batch, until none is left or the run's time
    /// is up. How many were read.
    pub async fn read_due_calendars(&self, deadline: &JobDeadline) -> Result<u64, sqlx::Error> {
        let started_at = Instant::now();
        // Each calendar is tried once a run: one whose claim another reader won, or that stays
        // due for any other reason, is not tried again and again.
        let mut tried = HashSet::new();
        let mut read = 0;
        loop {
            let due: Vec<DueCalendar> = sqlx::query_as(
                r#"SELECT "_id", "nextReadAt"
                   FROM "ScheduledMaintenanceExternalCalendar"
                   WHERE "deletedAt" IS NULL
                     AND "isEnabled" = TRUE
                     AND ("nextReadAt" IS NULL OR "nextReadAt" <= $1)
                   ORDER BY "nextReadAt" ASC
                   LIMIT $2"#,
            )
            .bind(Utc::now())
            .bind(i64::try_from(READ_BATCH_SIZE).unwrap_or(i64::MAX))
            .fetch_all(&self.pool)
            .await?;
            let is_last_batch = due.len() < READ_BATCH_SIZE;
            let untried: Vec<DueCalendar> = due
                .into_iter()
                .filter(|(id, _)| !tried.contains(id))
                .collect();
            // One with nothing new in it holds only calendars this run tried.
            let has_nothing_new = untried.is_empty();
            for (id, next_read_at) in untried {
                if started_at.elapsed() >= READ_RUN_BUDGET || deadline.has_passed() {
                    return Ok(read);
                }
                tried.insert(id);
                if !self.claim(id, next_read_at, Utc::now()).await? {
                    continue;
                }
                // One calendar that fails to be read never stops the rest.
                match self.read_calendar(id).await {
                    Ok(()) => read += 1,
                    Err(error) => {
                        tracing::error!(
                            calendar_id = %id,
                            %error,
                            "an external calendar could not be read"
                        );
                        one_failed("external calendars", &error);
                    }
                }
            }
            if is_last_batch || has_nothing_new {
                return Ok(read);
            }
        }
    }

    /// Read now: reads one calendar at once, for someone who may update it (the route checks that
    /// first). What the read found is written on the calendar.
    pub async fn read_now(&self, id: Uuid) -> Result<(), ReadNowError> {
        let now = Utc::now();
        let asked: AskedCalendar = sqlx::query_as(
            r#"SELECT "isEnabled", "nextReadAt", "lastReadAttemptAt"
               FROM "ScheduledMaintenanceExternalCalendar"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(ReadNowError::NotFound)?;
        let (is_enabled, next_read_at, last_read_attempt_at) = asked;
        if is_enabled == Some(false) {
            return Err(ReadNowError::TurnedOff);
        }
        let cooldown = Span::seconds(READ_NOW_COOLDOWN_SECONDS);
        let was_just_read = last_read_attempt_at.is_some_and(|attempt| now - attempt < cooldown);
        if was_just_read || !self.claim(id, next_read_at, now).await? {
            return Err(ReadNowError::TooSoon);
        }
        Ok(self.read_calendar(id).await?)
    }

    /// Claims a calendar for a read: its next read moves to the end of a lease, and its read
    /// attempt is now - if nobody moved it since it was `expected`, so of two readers that race
    /// for it exactly one wins.
    async fn claim(
        &self,
        id: Uuid,
        expected: Option<DateTime<Utc>>,
        now: DateTime<Utc>,
    ) -> Result<bool, sqlx::Error> {
        let claimed = sqlx::query(
            r#"UPDATE "ScheduledMaintenanceExternalCalendar"
               SET "nextReadAt" = $3, "lastReadAttemptAt" = $4
               WHERE "_id" = $1
                 AND "deletedAt" IS NULL
                 AND "nextReadAt" IS NOT DISTINCT FROM $2"#,
        )
        .bind(id)
        .bind(expected)
        .bind(now + Span::minutes(READ_LEASE_MINUTES))
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(claimed.rows_affected() == 1)
    }

    /// Reads one claimed calendar and writes what happened.
    async fn read_calendar(&self, id: Uuid) -> Result<(), sqlx::Error> {
        let calendar: Option<CalendarRow> = sqlx::query_as(
            r#"SELECT "projectId", "calendarUrl", "refreshIntervalInMinutes", "contentDigest"
               FROM "ScheduledMaintenanceExternalCalendar"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(calendar) = calendar.map(ReadCalendar::from) else {
            return Ok(());
        };
        let link = self.secrets.link(calendar.link.as_deref());
        if link.is_empty() {
            return Ok(());
        }
        let fetched = fetch_calendar(&link, &self.access).await;
        let now = Utc::now();
        let text = match fetched {
            Ok(text) => text,
            Err(failure) => return self.write_failure(id, &calendar, now, failure).await,
        };
        let digest = content_digest(&text, now);
        if calendar.content_digest.as_deref() == Some(digest.as_str()) {
            // Nothing changed since the last read: it worked, and holds what it held.
            return self.write_unchanged(id, &calendar, now).await;
        }
        let held = match events_of(text, now).await {
            Ok(held) => held,
            Err(error) => {
                let failure = CalendarReadFailure::from(error);
                return self.write_failure(id, &calendar, now, failure).await;
            }
        };
        self.write_events(id, &calendar, &link, (now, &held, &digest))
            .await
    }

    /// Replaces the calendar's events with the ones it holds now, and writes the read on it - in
    /// one transaction, so the calendar never shows half of an old read and half of a new one.
    ///
    /// The link may have been replaced while it was read: what it held is then not the calendar's
    /// any more, and the next read reads the new one.
    async fn write_events(
        &self,
        id: Uuid,
        calendar: &ReadCalendar,
        link: &str,
        (now, held, digest): (DateTime<Utc>, &CalendarEvents, &str),
    ) -> Result<(), sqlx::Error> {
        let mut transaction = self.pool.begin().await?;
        let current: Option<Option<String>> = sqlx::query_scalar(
            r#"SELECT "calendarUrl"
               FROM "ScheduledMaintenanceExternalCalendar"
               WHERE "_id" = $1 AND "deletedAt" IS NULL
               FOR UPDATE"#,
        )
        .bind(id)
        .fetch_optional(&mut *transaction)
        .await?;
        let current = current.map(|stored| self.secrets.link(stored.as_deref()));
        if current.as_deref() != Some(link) {
            return Ok(());
        }
        sqlx::query(
            r#"DELETE FROM "ScheduledMaintenanceExternalCalendarEvent"
               WHERE "scheduledMaintenanceExternalCalendarId" = $1"#,
        )
        .bind(id)
        .execute(&mut *transaction)
        .await?;
        for events in held.events.chunks(INSERT_CHUNK_SIZE) {
            let of = |read: fn(&CalendarEvent) -> DateTime<Utc>| -> Vec<DateTime<Utc>> {
                events.iter().map(read).collect()
            };
            let titles: Vec<&str> = events.iter().map(|event| event.title.as_str()).collect();
            let all_day: Vec<bool> = events.iter().map(|event| event.is_all_day).collect();
            sqlx::query(
                r#"INSERT INTO "ScheduledMaintenanceExternalCalendarEvent"
                     ("projectId", "scheduledMaintenanceExternalCalendarId",
                      "title", "startsAt", "endsAt", "isAllDay", "version", "createdByActorType")
                   SELECT $1, $2, "event"."title", "event"."startsAt", "event"."endsAt",
                          "event"."isAllDay", 1, 'System'
                   FROM unnest($3::text[], $4::timestamptz[], $5::timestamptz[], $6::boolean[])
                     AS "event"("title", "startsAt", "endsAt", "isAllDay")"#,
            )
            .bind(calendar.project_id)
            .bind(id)
            .bind(titles)
            .bind(of(|event| event.starts_at))
            .bind(of(|event| event.ends_at))
            .bind(all_day)
            .execute(&mut *transaction)
            .await?;
        }
        sqlx::query(
            r#"UPDATE "ScheduledMaintenanceExternalCalendar"
               SET "lastReadAt" = $2,
                   "lastReadAttemptAt" = $2,
                   "lastReadError" = NULL,
                   "lastReadHttpStatus" = NULL,
                   "nextReadAt" = $3,
                   "eventCount" = $4,
                   "hasMoreEvents" = $5,
                   "contentDigest" = $6,
                   "updatedAt" = NOW(),
                   "version" = "version" + 1
               WHERE "_id" = $1"#,
        )
        .bind(id)
        .bind(now)
        .bind(next_read_at(now, calendar.refresh_interval, false))
        .bind(i32::try_from(held.events.len()).unwrap_or(i32::MAX))
        .bind(held.has_more_events)
        .bind(digest)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await
    }

    /// Writes on the calendar that its link was read and held what it held before; nothing where
    /// it has another link by now.
    async fn write_unchanged(
        &self,
        id: Uuid,
        calendar: &ReadCalendar,
        now: DateTime<Utc>,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"UPDATE "ScheduledMaintenanceExternalCalendar"
               SET "lastReadAt" = $2,
                   "lastReadAttemptAt" = $2,
                   "lastReadError" = NULL,
                   "lastReadHttpStatus" = NULL,
                   "nextReadAt" = $3,
                   "updatedAt" = NOW(),
                   "version" = "version" + 1
               WHERE "_id" = $1 AND "deletedAt" IS NULL AND "calendarUrl" = $4"#,
        )
        .bind(id)
        .bind(now)
        .bind(next_read_at(now, calendar.refresh_interval, false))
        .bind(&calendar.link)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Writes on the calendar why its link could not be read; nothing where it has another by now.
    async fn write_failure(
        &self,
        id: Uuid,
        calendar: &ReadCalendar,
        now: DateTime<Utc>,
        failure: CalendarReadFailure,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"UPDATE "ScheduledMaintenanceExternalCalendar"
               SET "lastReadAttemptAt" = $2,
                   "lastReadError" = $3,
                   "lastReadHttpStatus" = $4,
                   "nextReadAt" = $5,
                   "updatedAt" = NOW(),
                   "version" = "version" + 1
               WHERE "_id" = $1 AND "deletedAt" IS NULL AND "calendarUrl" = $6"#,
        )
        .bind(id)
        .bind(now)
        .bind(failure.error.as_str())
        .bind(failure.http_status.map(i32::from))
        .bind(next_read_at(now, calendar.refresh_interval, true))
        .bind(&calendar.link)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

/// The events the calendar `text` holds in the window around `now`.
async fn events_of(text: String, now: DateTime<Utc>) -> Result<CalendarEvents, CalendarReadError> {
    let window = calendar_window(now);
    work_out(move || ou_ical::read_events(&text, now, window, &Limits::default())).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(text: &str) -> Result<DateTime<Utc>, chrono::ParseError> {
        DateTime::parse_from_rfc3339(text).map(|at| at.with_timezone(&Utc))
    }

    #[test]
    fn the_window_runs_from_90_days_back_to_a_year_ahead() -> Result<(), chrono::ParseError> {
        let window = calendar_window(utc("2026-10-15T10:20:00Z")?);
        assert_eq!(window.starts_at, utc("2026-07-17T00:00:00Z")?);
        assert_eq!(window.ends_at, utc("2027-10-16T00:00:00Z")?);
        Ok(())
    }

    /// The same text is worked out again on another day: the window moved.
    #[test]
    fn a_digest_is_of_the_text_and_the_day() -> Result<(), chrono::ParseError> {
        let today = content_digest("BEGIN:VCALENDAR", utc("2026-10-15T10:20:00Z")?);
        assert_eq!(
            content_digest("BEGIN:VCALENDAR", utc("2026-10-15T23:59:00Z")?),
            today
        );
        assert_ne!(
            content_digest("BEGIN:VCALENDAR", utc("2026-10-16T00:01:00Z")?),
            today
        );
        assert_ne!(
            content_digest("BEGIN:VCALENDAR\r\n", utc("2026-10-15T10:20:00Z")?),
            today
        );
        Ok(())
    }

    #[test]
    fn the_next_read_is_one_interval_on_or_an_hour_after_a_failure(
    ) -> Result<(), chrono::ParseError> {
        let now = utc("2026-10-15T10:20:00Z")?;
        let minutes =
            |interval, has_failed| (next_read_at(now, interval, has_failed) - now).num_minutes();
        assert_eq!(minutes(Some(15), false), 15);
        assert_eq!(minutes(Some(15), true), 60);
        assert_eq!(minutes(Some(360), true), 360);
        assert_eq!(minutes(None, false), 60);
        // One that is not a choice is the nearest longer one, or the longest.
        assert_eq!(minutes(Some(1), false), 15);
        assert_eq!(minutes(Some(61), false), 360);
        assert_eq!(minutes(Some(10_000), false), 1440);
        Ok(())
    }

    #[tokio::test]
    async fn a_calendar_is_worked_out_beside_the_servers_other_work() {
        let here = std::thread::current().id();
        let there = work_out(|| Ok(std::thread::current().id())).await;
        assert!(there.is_ok_and(|there| there != here));
    }

    #[test]
    fn a_redirect_is_followed_only_to_an_address_of_the_web() -> Result<(), url::ParseError> {
        let from = Url::parse("https://calendar.example.com/feeds/a.ics")?;
        let target = |location: &str| redirect_target(&from, location).map(String::from);
        assert_eq!(
            target(" /b.ics#today ").as_deref(),
            Some("https://calendar.example.com/b.ics")
        );
        assert_eq!(
            target("http://other.example.com/c.ics").as_deref(),
            Some("http://other.example.com/c.ics")
        );
        for location in [
            "",
            "file:///etc/passwd",
            "ftp://example.com/a.ics",
            "https://user:secret@example.com/a.ics",
            "https://[",
        ] {
            assert_eq!(target(location), None, "{location}");
        }
        Ok(())
    }

    /// `#17279`: whoever adds a calendar reads why it was not read, so where private addresses
    /// are blocked for everyone, a link into the server's own network reads as one to no host.
    #[test]
    fn a_link_into_the_servers_network_reads_as_one_to_no_host() {
        let failure = |setting: (&str, &str), billed: bool, address: [u8; 4]| {
            LinkAccess::from_env(&EnvSource::from_pairs([setting]), billed)
                .policy
                .validate_url_and_ips("https://cal.example.com/me.ics", &[IpAddr::from(address)])
                .err()
                .map(|refusal| no_answer(&HttpClientError::Ssrf(refusal)))
        };
        for (setting, billed) in [
            (("BILLING_ENABLED", "true"), true),
            (("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "true"), false),
        ] {
            for address in [[10, 0, 3, 7], [127, 0, 0, 1]] {
                let failure = failure(setting, billed, address);
                assert_eq!(failure, Some(CalendarReadError::Unreachable), "{setting:?}");
            }
            assert_eq!(failure(setting, billed, [93, 184, 216, 34]), None);
        }
        let own_network = ("BILLING_ENABLED", "false");
        assert_eq!(failure(own_network, false, [10, 0, 3, 7]), None);
        assert_eq!(
            failure(own_network, false, [127, 0, 0, 1]),
            Some(CalendarReadError::NotAllowed)
        );
    }

    /// `#17279`: a name that only a server's own network has is refused as what it is, so nobody
    /// learns which of them exist: `localhost` does, the other does not.
    #[tokio::test]
    async fn a_link_to_a_name_of_the_servers_network_reads_the_same_whether_it_exists() {
        let access =
            LinkAccess::from_env(&EnvSource::from_pairs([("BILLING_ENABLED", "true")]), true);
        for host in ["localhost", "no-such-name-in-this-network"] {
            let read = follow(&format!("https://{host}/me.ics"), &access).await;
            let failure = read.err().map(|failure| failure.error);
            assert_eq!(failure, Some(CalendarReadError::NotAllowed), "{host}");
        }
    }

    #[test]
    fn link_access_blocks_private_addresses_when_billing_enabled_even_if_env_false() {
        let cloud_env = EnvSource::from_pairs([
            ("BILLING_ENABLED", "true"),
            ("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "false"),
        ]);
        let cloud = LinkAccess::from_env(&cloud_env, true);
        assert!(!cloud.policy.allow_private_networks);
        for ip in [IpAddr::from([10, 0, 0, 1]), IpAddr::from([192, 168, 1, 10])] {
            assert!(
                cloud
                    .policy
                    .validate_url_and_ips(&format!("http://{ip}/cal.ics"), &[ip])
                    .is_err(),
                "cloud LinkAccess must block RFC1918 {ip} even when DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES=false"
            );
        }

        let self_hosted_env = EnvSource::from_pairs([
            ("BILLING_ENABLED", "false"),
            ("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "false"),
        ]);
        let self_hosted = LinkAccess::from_env(&self_hosted_env, false);
        assert!(self_hosted.policy.allow_private_networks);
        for ip in [IpAddr::from([10, 0, 0, 1]), IpAddr::from([192, 168, 1, 10])] {
            assert!(
                self_hosted
                    .policy
                    .validate_url_and_ips(&format!("http://{ip}/cal.ics"), &[ip])
                    .is_ok(),
                "self-hosted LinkAccess must allow RFC1918 {ip} when both flags are false"
            );
        }
    }
}
