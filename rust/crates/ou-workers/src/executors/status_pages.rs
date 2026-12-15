//! Production executors for `StatusPage`, `Announcement`, and remaining
//! `ScheduledMaintenance` jobs (3 domains, 11 jobs; `ChangeStateToOngoing`
//! and `ChangeStateToEnded` remain in `executors::scheduled_maintenance`).

use crate::catalog::{
    DomainExecutorRegistry, DomainJobExecutor, JobDomain, JobExecutionResult, JobSpec,
};
use crate::cron::{HandlerError, WorkerJobContext};
use crate::execution::JobDeadline;
use crate::executors::status_page_subscribers::{
    run_subscriber_notification_job, send_scheduled_maintenance_subscriber_reminders,
    send_status_page_reports, SubscriberNotificationJobKind,
};
use crate::executors::support::{failed, ExecutorDeps};
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, NaiveDate, NaiveDateTime, TimeZone, Utc};
use chrono_tz::Tz;
use ou_crypto::decrypt_with_rotation;
use ou_http_kit::ssrf::SsrfPolicy;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use sha2::{Digest, Sha256};
use sqlx::Row;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration as StdDuration;
use url::Url;
use uuid::Uuid;

const BATCH_LIMIT: i64 = 500;
const CALENDAR_REFRESH_BATCH: i64 = 20;
const CALENDAR_CLAIM_LEASE_MINUTES: i64 = 5;
const MAX_EXTERNAL_CALENDAR_BYTES: usize = 2 * 1024 * 1024;
const EXTERNAL_CALENDAR_TIMEOUT: StdDuration = StdDuration::from_secs(15);
const MAX_EXTERNAL_CALENDAR_EVENTS: usize = 2_000;
const ENCRYPTED_VALUE_PREFIX: &str = "U2FsdGVkX1";
const MAX_STUCK_PER_TABLE: i64 = 100;
/// `SubscriberNotificationTiming.STUCK_AFTER_IN_MS` (`JOB_TIMEOUT_IN_MS` 30m + 10m = 40 minutes).
const SUBSCRIBER_STUCK_AFTER_MINUTES: i64 = 40;

const INTERRUPTED_RESENDS_MESSAGE: &str =
    "Interrupted: this notification stopped before it finished sending. Retry sends it again to every status page.";
const INTERRUPTED_RESUMES_MESSAGE: &str =
    "Interrupted: this notification stopped before it finished sending. Retry sends it to the remaining status pages.";

/// Registers executors for [`JobDomain::ScheduledMaintenance`],
/// [`JobDomain::Announcement`], and [`JobDomain::StatusPage`].
pub fn register(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    let executor: Arc<dyn DomainJobExecutor> = Arc::new(StatusPagesExecutor { deps: deps.clone() });
    registry.register_domain(JobDomain::ScheduledMaintenance, Arc::clone(&executor));
    registry.register_domain(JobDomain::Announcement, Arc::clone(&executor));
    registry.register_domain(JobDomain::StatusPage, executor);
}

/// Executes status page, announcement, and scheduled maintenance domain jobs.
#[derive(Debug, Clone)]
pub struct StatusPagesExecutor {
    deps: ExecutorDeps,
}

impl StatusPagesExecutor {
    /// Creates a [`StatusPagesExecutor`] backed by `deps`.
    pub fn new(deps: ExecutorDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl DomainJobExecutor for StatusPagesExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let count = match spec.name {
            "ScheduledMaintenance:ScheduleRecurringEvents" => {
                schedule_recurring_events(&self.deps, &ctx.deadline).await?
            }
            "ScheduledMaintenance:RefreshExternalCalendars" => {
                refresh_external_calendars(&self.deps, &ctx.deadline).await?
            }
            "ScheduledMaintenance:SendNotificationToSubscribers" => {
                run_subscriber_notification_job(
                    &self.deps,
                    &ctx.deadline,
                    SubscriberNotificationJobKind::ScheduledMaintenanceCreated,
                )
                .await?
            }
            "ScheduledMaintenance:SendSubscriberRemindersOnEventScheduled" => {
                send_scheduled_maintenance_subscriber_reminders(&self.deps, &ctx.deadline).await?
            }
            "ScheduledMaintenancePublicNote:SendNotificationToSubscribers" => {
                run_subscriber_notification_job(
                    &self.deps,
                    &ctx.deadline,
                    SubscriberNotificationJobKind::ScheduledMaintenanceNoteCreated,
                )
                .await?
            }
            "ScheduledMaintenancePublicNote:SendUpdateNotificationToSubscribers" => {
                run_subscriber_notification_job(
                    &self.deps,
                    &ctx.deadline,
                    SubscriberNotificationJobKind::ScheduledMaintenanceNoteUpdated,
                )
                .await?
            }
            "ScheduledMaintenanceStateTimeline:SendNotificationToSubscribers" => {
                run_subscriber_notification_job(
                    &self.deps,
                    &ctx.deadline,
                    SubscriberNotificationJobKind::ScheduledMaintenanceStateChanged,
                )
                .await?
            }
            "Announcement:SendNotificationToSubscribers" => {
                run_subscriber_notification_job(
                    &self.deps,
                    &ctx.deadline,
                    SubscriberNotificationJobKind::AnnouncementCreated,
                )
                .await?
            }
            "Announcement:SendUpdateNotificationToSubscribers" => {
                run_subscriber_notification_job(
                    &self.deps,
                    &ctx.deadline,
                    SubscriberNotificationJobKind::AnnouncementUpdated,
                )
                .await?
            }
            "StatusPage:SendReportToSubscribers" => {
                send_status_page_reports(&self.deps, &ctx.deadline).await?
            }
            "StatusPageSubscriber:TimeoutStuckNotifications" => {
                timeout_stuck_subscriber_notifications(&self.deps, &ctx.deadline).await?
            }
            _ => {
                return Err(HandlerError::Failed(format!(
                    "StatusPagesExecutor received unexpected job {}",
                    spec.name
                )));
            }
        };

        Ok(JobExecutionResult {
            records_processed: count,
            summary: format!("{}: processed {count} records", spec.name),
        })
    }
}

/// Schedules due recurring maintenance events from `ScheduledMaintenanceTemplate`.
async fn schedule_recurring_events(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let templates = sqlx::query(
        r#"SELECT "_id", "projectId", "title", "description",
                  "firstEventStartsAt", "firstEventEndsAt",
                  "shouldStatusPageSubscribersBeNotifiedOnEventCreated",
                  "shouldStatusPageSubscribersBeNotifiedWhenEventChangedToOngoing",
                  "shouldStatusPageSubscribersBeNotifiedWhenEventChangedToEnded"
           FROM "ScheduledMaintenanceTemplate"
           WHERE "deletedAt" IS NULL
             AND "isRecurringEvent" = TRUE
             AND "scheduleNextEventAt" IS NOT NULL
             AND "scheduleNextEventAt" <= $1
           ORDER BY "scheduleNextEventAt" ASC
           LIMIT $2"#,
    )
    .bind(now)
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    let mut scheduled = 0u64;
    for tpl in templates {
        if deadline.has_passed() {
            break;
        }
        let tpl_id: Uuid = tpl.try_get("_id").map_err(failed)?;
        let project_id: Uuid = tpl.try_get("projectId").map_err(failed)?;
        let title: String = tpl.try_get("title").map_err(failed)?;
        let description: Option<String> = tpl.try_get("description").map_err(failed)?;
        let first_start: Option<chrono::DateTime<Utc>> =
            tpl.try_get("firstEventStartsAt").map_err(failed)?;
        let first_end: Option<chrono::DateTime<Utc>> =
            tpl.try_get("firstEventEndsAt").map_err(failed)?;
        let notify_created: bool = tpl
            .try_get::<Option<bool>, _>("shouldStatusPageSubscribersBeNotifiedOnEventCreated")
            .map_err(failed)?
            .unwrap_or(true);
        let notify_ongoing: bool = tpl
            .try_get::<Option<bool>, _>(
                "shouldStatusPageSubscribersBeNotifiedWhenEventChangedToOngoing",
            )
            .map_err(failed)?
            .unwrap_or(true);
        let notify_ended: bool = tpl
            .try_get::<Option<bool>, _>(
                "shouldStatusPageSubscribersBeNotifiedWhenEventChangedToEnded",
            )
            .map_err(failed)?
            .unwrap_or(true);

        let duration = match (first_start, first_end) {
            (Some(s), Some(e)) if e > s => e.signed_duration_since(s),
            _ => ChronoDuration::hours(1),
        };
        let starts_at = now + ChronoDuration::hours(1);
        let ends_at = starts_at + duration;

        let scheduled_state: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id"
               FROM "ScheduledMaintenanceState"
               WHERE "projectId" = $1
                 AND "deletedAt" IS NULL
                 AND "isScheduledState" = TRUE
               ORDER BY "order" ASC, "createdAt" ASC
               LIMIT 1"#,
        )
        .bind(project_id)
        .fetch_optional(&deps.pool)
        .await
        .map_err(failed)?;

        if let Some(state_id) = scheduled_state {
            let event_id = Uuid::new_v4();
            let slug = format!("maintenance-{}", event_id.simple());
            sqlx::query(
                r#"INSERT INTO "ScheduledMaintenance"
                   ("_id", "version", "projectId", "title", "description", "slug",
                    "currentScheduledMaintenanceStateId", "startsAt", "endsAt",
                    "shouldStatusPageSubscribersBeNotifiedOnEventCreated",
                    "shouldStatusPageSubscribersBeNotifiedWhenEventChangedToOngoing",
                    "shouldStatusPageSubscribersBeNotifiedWhenEventChangedToEnded",
                    "subscriberNotificationStatusOnEventScheduled")
                   VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, 'Pending')"#,
            )
            .bind(event_id)
            .bind(project_id)
            .bind(title)
            .bind(description.unwrap_or_default())
            .bind(slug)
            .bind(state_id)
            .bind(starts_at)
            .bind(ends_at)
            .bind(notify_created)
            .bind(notify_ongoing)
            .bind(notify_ended)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            scheduled = scheduled.saturating_add(1);
        }

        let next_schedule = now + ChronoDuration::days(7);
        sqlx::query(
            r#"UPDATE "ScheduledMaintenanceTemplate"
               SET "scheduleNextEventAt" = $2,
                   "updatedAt" = NOW()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(tpl_id)
        .bind(next_schedule)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
    }
    Ok(scheduled)
}

/// Pins DNS resolution for a single host to validated IPs to prevent SSRF DNS rebinding.
#[derive(Debug)]
struct CalendarPinnedDns {
    host: String,
    ips: Vec<IpAddr>,
}

impl Resolve for CalendarPinnedDns {
    fn resolve(&self, name: Name) -> Resolving {
        let host = self.host.clone();
        let ips = self.ips.clone();
        let req = name.as_str().to_string();
        Box::pin(async move {
            if req.eq_ignore_ascii_case(&host) {
                let addrs: Addrs = Box::new(ips.into_iter().map(|ip| SocketAddr::new(ip, 0)));
                Ok(addrs)
            } else {
                Err(Box::new(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!("DNS resolution rejected unexpected host: {req}"),
                ))
                    as Box<dyn std::error::Error + Send + Sync>)
            }
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedCalendarEvent {
    title: String,
    starts_at: DateTime<Utc>,
    ends_at: DateTime<Utc>,
    is_all_day: bool,
}

fn unfold_ics_lines(raw: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for part in raw.replace("\r\n", "\n").replace('\r', "\n").split('\n') {
        if let Some(rest) = part.strip_prefix(' ').or_else(|| part.strip_prefix('\t')) {
            if let Some(last) = lines.last_mut() {
                last.push_str(rest);
                continue;
            }
        }
        lines.push(part.to_string());
    }
    lines
}

fn unescape_ics_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('n' | 'N') => out.push('\n'),
                Some('\\') => out.push('\\'),
                Some(',') => out.push(','),
                Some(';') => out.push(';'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn parse_ics_temporal(value: &str, params: &[&str]) -> Option<(DateTime<Utc>, bool)> {
    let is_date_param = params
        .iter()
        .any(|p| p.trim().eq_ignore_ascii_case("VALUE=DATE"));
    let tzid = params.iter().find_map(|p| {
        let (k, v) = p.split_once('=')?;
        if k.trim().eq_ignore_ascii_case("TZID") {
            Some(v.trim().trim_matches('"'))
        } else {
            None
        }
    });

    if is_date_param || (value.len() == 8 && value.bytes().all(|b| b.is_ascii_digit())) {
        let day = NaiveDate::parse_from_str(value, "%Y%m%d").ok()?;
        let dt = NaiveDateTime::from(day).and_utc();
        return Some((dt, true));
    }

    if let Some(stripped) = value.strip_suffix('Z').or_else(|| value.strip_suffix('z')) {
        let naive = NaiveDateTime::parse_from_str(stripped, "%Y%m%dT%H%M%S").ok()?;
        return Some((Utc.from_utc_datetime(&naive), false));
    }

    if let Ok(naive) = NaiveDateTime::parse_from_str(value, "%Y%m%dT%H%M%S") {
        if let Some(tz_name) = tzid {
            if let Ok(tz) = tz_name.parse::<Tz>() {
                if let Some(local) = tz
                    .from_local_datetime(&naive)
                    .earliest()
                    .or_else(|| tz.from_local_datetime(&naive).latest())
                {
                    return Some((local.with_timezone(&Utc), false));
                }
            }
        }
        return Some((Utc.from_utc_datetime(&naive), false));
    }

    None
}

fn parse_ics_events(raw: &str) -> Result<(Vec<ParsedCalendarEvent>, bool), String> {
    let lines = unfold_ics_lines(raw);
    if !lines
        .iter()
        .any(|l| l.trim().eq_ignore_ascii_case("BEGIN:VCALENDAR"))
    {
        return Err("Calendar response is not a valid iCalendar feed.".to_string());
    }

    let mut events = Vec::new();
    let mut in_event = false;
    let mut dtstart: Option<(DateTime<Utc>, bool)> = None;
    let mut dtend: Option<(DateTime<Utc>, bool)> = None;
    let mut summary: Option<String> = None;

    for line in lines {
        let trimmed = line.trim();
        if trimmed.eq_ignore_ascii_case("BEGIN:VEVENT") {
            in_event = true;
            dtstart = None;
            dtend = None;
            summary = None;
            continue;
        }
        if trimmed.eq_ignore_ascii_case("END:VEVENT") {
            if in_event {
                if let Some((start_dt, is_all_day)) = dtstart {
                    let end_dt = match dtend {
                        Some((end, _)) if end > start_dt => end,
                        _ if is_all_day => start_dt + ChronoDuration::days(1),
                        _ => start_dt + ChronoDuration::hours(1),
                    };
                    let title = summary
                        .take()
                        .unwrap_or_else(|| "Scheduled event".to_string())
                        .chars()
                        .take(500)
                        .collect();
                    events.push(ParsedCalendarEvent {
                        title,
                        starts_at: start_dt,
                        ends_at: end_dt,
                        is_all_day,
                    });
                }
            }
            in_event = false;
            continue;
        }
        if !in_event {
            continue;
        }
        let Some((lhs, value)) = line.split_once(':') else {
            continue;
        };
        let mut parts = lhs.split(';');
        let prop = parts.next().unwrap_or_default().trim().to_ascii_uppercase();
        let params: Vec<&str> = parts.collect();
        match prop.as_str() {
            "DTSTART" => dtstart = parse_ics_temporal(value.trim(), &params),
            "DTEND" => dtend = parse_ics_temporal(value.trim(), &params),
            "SUMMARY" => {
                let text = unescape_ics_text(value);
                let t = text.trim();
                if !t.is_empty() {
                    summary = Some(t.to_string());
                }
            }
            _ => {}
        }
    }

    events.sort_by(|a, b| {
        a.starts_at
            .cmp(&b.starts_at)
            .then_with(|| a.ends_at.cmp(&b.ends_at))
            .then_with(|| a.title.cmp(&b.title))
    });
    events.dedup();
    let has_more = events.len() > MAX_EXTERNAL_CALENDAR_EVENTS;
    if has_more {
        events.truncate(MAX_EXTERNAL_CALENDAR_EVENTS);
    }
    Ok((events, has_more))
}

async fn fetch_external_calendar_ics(
    raw_url: &str,
) -> Result<(String, u16), (String, Option<i32>)> {
    let parsed = Url::parse(raw_url).map_err(|_| ("Invalid calendar URL.".to_string(), None))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| ("Calendar URL has no host.".to_string(), None))?
        .to_string();
    let port = parsed.port_or_known_default().unwrap_or(443);

    let resolved_ips: Vec<IpAddr> = if let Ok(ip) = host.parse::<IpAddr>() {
        vec![ip]
    } else {
        tokio::net::lookup_host((host.as_str(), port))
            .await
            .map_err(|err| (format!("DNS lookup failed: {err}"), None))?
            .map(|sa| sa.ip())
            .collect()
    };

    let policy = SsrfPolicy::default();
    let validated = policy
        .validate_url_and_ips(raw_url, &resolved_ips)
        .map_err(|err| (format!("Calendar URL blocked: {err}"), None))?;

    let mut builder = ou_http_kit::trusting_process_roots(reqwest::Client::builder())
        .redirect(reqwest::redirect::Policy::none())
        .timeout(EXTERNAL_CALENDAR_TIMEOUT);
    if let Some(url::Host::Domain(domain)) = validated.host() {
        builder = builder.dns_resolver(Arc::new(CalendarPinnedDns {
            host: domain.to_string(),
            ips: resolved_ips,
        }));
    }
    let client = builder
        .build()
        .map_err(|err| (format!("HTTP client error: {err}"), None))?;

    let mut resp = client
        .get(validated.as_str())
        .header(reqwest::header::ACCEPT, "text/calendar, text/plain;q=0.9")
        .send()
        .await
        .map_err(|err| (format!("Could not reach calendar URL: {err}"), None))?;

    let status = resp.status().as_u16();
    if !resp.status().is_success() {
        return Err((
            format!("Calendar URL returned HTTP {status}."),
            Some(i32::from(status)),
        ));
    }

    let mut buf = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|err| {
        (
            format!("Failed reading calendar body: {err}"),
            Some(i32::from(status)),
        )
    })? {
        if buf.len().saturating_add(chunk.len()) > MAX_EXTERNAL_CALENDAR_BYTES {
            return Err((
                "Calendar feed exceeds 2 MiB size limit.".to_string(),
                Some(i32::from(status)),
            ));
        }
        buf.extend_from_slice(&chunk);
    }

    Ok((String::from_utf8_lossy(&buf).into_owned(), status))
}

fn decrypt_calendar_url(raw: &str, deps: &ExecutorDeps) -> String {
    let trimmed = raw.trim();
    if !trimmed.starts_with(ENCRYPTED_VALUE_PREFIX) {
        return trimmed.to_string();
    }
    let secret = deps
        .env
        .get_non_empty("ENCRYPTION_SECRET")
        .unwrap_or_default();
    let prev = deps.env.get_non_empty("ENCRYPTION_SECRET_PREVIOUS");
    decrypt_with_rotation(trimmed, &secret, prev.as_deref()).unwrap_or_default()
}

/// Claims due `ScheduledMaintenanceExternalCalendar` rows, fetches and validates
/// their iCalendar feeds (SSRF-guarded, 2 MiB limit), short-circuits unchanged
/// SHA-256 `contentDigest`s, and transactionally replaces
/// `ScheduledMaintenanceExternalCalendarEvent` rows.
async fn refresh_external_calendars(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let claim_until = now + ChronoDuration::minutes(CALENDAR_CLAIM_LEASE_MINUTES);

    let claimed = sqlx::query(
        r#"WITH due AS (
               SELECT "_id"
               FROM "ScheduledMaintenanceExternalCalendar"
               WHERE "deletedAt" IS NULL
                 AND "isEnabled" = TRUE
                 AND ("nextReadAt" IS NULL OR "nextReadAt" <= $1)
               ORDER BY "_id" ASC
               LIMIT $2
               FOR UPDATE SKIP LOCKED
           )
           UPDATE "ScheduledMaintenanceExternalCalendar" AS cal
           SET "lastReadAttemptAt" = $1,
               "nextReadAt" = $3,
               "updatedAt" = $1,
               "version" = cal."version" + 1
           FROM due
           WHERE cal."_id" = due."_id"
           RETURNING cal."_id", cal."projectId", cal."calendarUrl",
                     cal."refreshIntervalInMinutes", cal."contentDigest""#,
    )
    .bind(now)
    .bind(CALENDAR_REFRESH_BATCH)
    .bind(claim_until)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    let mut refreshed = 0u64;
    for row in claimed {
        if deadline.has_passed() {
            break;
        }
        let cal_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let raw_url: String = row.try_get("calendarUrl").unwrap_or_default();
        let interval_mins: i64 = i64::from(
            row.try_get::<Option<i32>, _>("refreshIntervalInMinutes")
                .ok()
                .flatten()
                .unwrap_or(60)
                .max(5),
        );
        let prev_digest: Option<String> = row.try_get("contentDigest").ok().flatten();
        let next_read = now + ChronoDuration::minutes(interval_mins);

        let url = decrypt_calendar_url(&raw_url, deps);
        if url.is_empty() {
            let _ = sqlx::query(
                r#"UPDATE "ScheduledMaintenanceExternalCalendar"
                   SET "lastReadError" = $2,
                       "lastReadHttpStatus" = NULL,
                       "nextReadAt" = $3,
                       "updatedAt" = NOW(),
                       "version" = "version" + 1
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(cal_id)
            .bind("Calendar URL is empty.")
            .bind(next_read)
            .execute(&deps.pool)
            .await;
            refreshed = refreshed.saturating_add(1);
            continue;
        }

        match fetch_external_calendar_ics(&url).await {
            Ok((body, status)) => {
                let digest = hex::encode(Sha256::digest(body.as_bytes()));
                if prev_digest.as_deref() == Some(digest.as_str()) {
                    sqlx::query(
                        r#"UPDATE "ScheduledMaintenanceExternalCalendar"
                           SET "lastReadAt" = $2,
                               "lastReadError" = NULL,
                               "lastReadHttpStatus" = $3,
                               "nextReadAt" = $4,
                               "updatedAt" = NOW(),
                               "version" = "version" + 1
                           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                    )
                    .bind(cal_id)
                    .bind(now)
                    .bind(i32::from(status))
                    .bind(next_read)
                    .execute(&deps.pool)
                    .await
                    .map_err(failed)?;
                    refreshed = refreshed.saturating_add(1);
                    continue;
                }

                match parse_ics_events(&body) {
                    Ok((events, has_more)) => {
                        let event_count = i32::try_from(events.len()).unwrap_or(i32::MAX);
                        let mut tx = deps.pool.begin().await.map_err(failed)?;
                        sqlx::query(
                            r#"DELETE FROM "ScheduledMaintenanceExternalCalendarEvent"
                               WHERE "scheduledMaintenanceExternalCalendarId" = $1"#,
                        )
                        .bind(cal_id)
                        .execute(&mut *tx)
                        .await
                        .map_err(failed)?;

                        for ev in &events {
                            sqlx::query(
                                r#"INSERT INTO "ScheduledMaintenanceExternalCalendarEvent"
                                   ("_id", "version", "projectId", "scheduledMaintenanceExternalCalendarId",
                                    "title", "startsAt", "endsAt", "isAllDay",
                                    "createdByActorType", "createdAt", "updatedAt")
                                   VALUES ($1, 1, $2, $3, $4, $5, $6, $7, 'System', $8, $8)"#,
                            )
                            .bind(Uuid::new_v4())
                            .bind(project_id)
                            .bind(cal_id)
                            .bind(&ev.title)
                            .bind(ev.starts_at)
                            .bind(ev.ends_at)
                            .bind(ev.is_all_day)
                            .bind(now)
                            .execute(&mut *tx)
                            .await
                            .map_err(failed)?;
                        }

                        sqlx::query(
                            r#"UPDATE "ScheduledMaintenanceExternalCalendar"
                               SET "lastReadAt" = $2,
                                   "lastReadError" = NULL,
                                   "lastReadHttpStatus" = $3,
                                   "eventCount" = $4,
                                   "hasMoreEvents" = $5,
                                   "contentDigest" = $6,
                                   "nextReadAt" = $7,
                                   "updatedAt" = NOW(),
                                   "version" = "version" + 1
                               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                        )
                        .bind(cal_id)
                        .bind(now)
                        .bind(i32::from(status))
                        .bind(event_count)
                        .bind(has_more)
                        .bind(&digest)
                        .bind(next_read)
                        .execute(&mut *tx)
                        .await
                        .map_err(failed)?;
                        tx.commit().await.map_err(failed)?;
                    }
                    Err(parse_err) => {
                        let clipped: String = parse_err.chars().take(100).collect();
                        let _ = sqlx::query(
                            r#"UPDATE "ScheduledMaintenanceExternalCalendar"
                               SET "lastReadError" = $2,
                                   "lastReadHttpStatus" = $3,
                                   "nextReadAt" = $4,
                                   "updatedAt" = NOW(),
                                   "version" = "version" + 1
                               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                        )
                        .bind(cal_id)
                        .bind(&clipped)
                        .bind(i32::from(status))
                        .bind(next_read)
                        .execute(&deps.pool)
                        .await;
                    }
                }
            }
            Err((err_msg, http_status)) => {
                let clipped: String = err_msg.chars().take(100).collect();
                let _ = sqlx::query(
                    r#"UPDATE "ScheduledMaintenanceExternalCalendar"
                       SET "lastReadError" = $2,
                           "lastReadHttpStatus" = $3,
                           "nextReadAt" = $4,
                           "updatedAt" = NOW(),
                           "version" = "version" + 1
                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(cal_id)
                .bind(&clipped)
                .bind(http_status)
                .bind(next_read)
                .execute(&deps.pool)
                .await;
            }
        }
        refreshed = refreshed.saturating_add(1);
    }
    Ok(refreshed)
}

struct StuckColumnSpec {
    table: &'static str,
    status_col: &'static str,
    message_col: &'static str,
    claimed_at_col: Option<&'static str>,
    has_pages_notified_col: bool,
}

const STUCK_COLUMNS: [StuckColumnSpec; 15] = [
    StuckColumnSpec {
        table: "Incident",
        status_col: "subscriberNotificationStatusOnIncidentCreated",
        message_col: "subscriberNotificationStatusMessage",
        claimed_at_col: Some("subscriberNotificationClaimedAtOnIncidentCreated"),
        has_pages_notified_col: true,
    },
    StuckColumnSpec {
        table: "Incident",
        status_col: "subscriberNotificationStatusOnPostmortemPublished",
        message_col: "subscriberNotificationStatusMessageOnPostmortemPublished",
        claimed_at_col: Some("subscriberNotificationClaimedAtOnPostmortemPublished"),
        has_pages_notified_col: false,
    },
    StuckColumnSpec {
        table: "IncidentStateTimeline",
        status_col: "subscriberNotificationStatus",
        message_col: "subscriberNotificationStatusMessage",
        claimed_at_col: None,
        has_pages_notified_col: false,
    },
    StuckColumnSpec {
        table: "IncidentPublicNote",
        status_col: "subscriberNotificationStatusOnNoteCreated",
        message_col: "subscriberNotificationStatusMessage",
        claimed_at_col: None,
        has_pages_notified_col: false,
    },
    StuckColumnSpec {
        table: "IncidentPublicNote",
        status_col: "subscriberNotificationStatusOnNoteUpdated",
        message_col: "subscriberNotificationStatusMessageOnNoteUpdated",
        claimed_at_col: None,
        has_pages_notified_col: false,
    },
    StuckColumnSpec {
        table: "IncidentEpisode",
        status_col: "subscriberNotificationStatusOnEpisodeCreated",
        message_col: "subscriberNotificationStatusMessage",
        claimed_at_col: Some("subscriberNotificationClaimedAtOnEpisodeCreated"),
        has_pages_notified_col: false,
    },
    StuckColumnSpec {
        table: "IncidentEpisodeStateTimeline",
        status_col: "subscriberNotificationStatus",
        message_col: "subscriberNotificationStatusMessage",
        claimed_at_col: None,
        has_pages_notified_col: false,
    },
    StuckColumnSpec {
        table: "IncidentEpisodePublicNote",
        status_col: "subscriberNotificationStatusOnNoteCreated",
        message_col: "subscriberNotificationStatusMessage",
        claimed_at_col: None,
        has_pages_notified_col: false,
    },
    StuckColumnSpec {
        table: "IncidentEpisodePublicNote",
        status_col: "subscriberNotificationStatusOnNoteUpdated",
        message_col: "subscriberNotificationStatusMessageOnNoteUpdated",
        claimed_at_col: None,
        has_pages_notified_col: false,
    },
    StuckColumnSpec {
        table: "ScheduledMaintenance",
        status_col: "subscriberNotificationStatusOnEventScheduled",
        message_col: "subscriberNotificationStatusMessage",
        claimed_at_col: None,
        has_pages_notified_col: false,
    },
    StuckColumnSpec {
        table: "ScheduledMaintenanceStateTimeline",
        status_col: "subscriberNotificationStatus",
        message_col: "subscriberNotificationStatusMessage",
        claimed_at_col: None,
        has_pages_notified_col: false,
    },
    StuckColumnSpec {
        table: "ScheduledMaintenancePublicNote",
        status_col: "subscriberNotificationStatusOnNoteCreated",
        message_col: "subscriberNotificationStatusMessage",
        claimed_at_col: None,
        has_pages_notified_col: false,
    },
    StuckColumnSpec {
        table: "ScheduledMaintenancePublicNote",
        status_col: "subscriberNotificationStatusOnNoteUpdated",
        message_col: "subscriberNotificationStatusMessageOnNoteUpdated",
        claimed_at_col: None,
        has_pages_notified_col: false,
    },
    StuckColumnSpec {
        table: "StatusPageAnnouncement",
        status_col: "subscriberNotificationStatus",
        message_col: "subscriberNotificationStatusMessage",
        claimed_at_col: None,
        has_pages_notified_col: false,
    },
    StuckColumnSpec {
        table: "StatusPageAnnouncement",
        status_col: "subscriberNotificationStatusOnAnnouncementUpdated",
        message_col: "subscriberNotificationStatusMessageOnAnnouncementUpdated",
        claimed_at_col: None,
        has_pages_notified_col: false,
    },
];

/// Exact port of `StatusPageSubscriber:TimeoutStuckNotifications`: sweeps all 15
/// subscriber-notification columns stuck in `'InProgress'` beyond the cutoff and
/// fails them with an optimistic `version` compare-and-set.
async fn timeout_stuck_subscriber_notifications(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    let cutoff = Utc::now() - ChronoDuration::minutes(SUBSCRIBER_STUCK_AFTER_MINUTES);
    let mut failed_count = 0u64;

    for spec in &STUCK_COLUMNS {
        if deadline.has_passed() {
            break;
        }
        let time_predicate = match spec.claimed_at_col {
            Some(col) => format!(r#"("{col}" < $1 OR ("{col}" IS NULL AND "updatedAt" < $1))"#),
            None => r#""updatedAt" < $1"#.to_string(),
        };
        let extra_col = if spec.has_pages_notified_col {
            r#", (jsonb_typeof("statusPagesNotifiedOnCreation") = 'array') AS "hasPages""#
        } else {
            r#", FALSE AS "hasPages""#
        };

        let select_sql = format!(
            r#"SELECT "_id", "version"{extra_col}
               FROM "{table}"
               WHERE "deletedAt" IS NULL
                 AND "{status}" = 'InProgress'
                 AND {time_predicate}
               ORDER BY "_id" ASC
               LIMIT $2"#,
            table = spec.table,
            status = spec.status_col,
        );

        let rows = sqlx::query(sqlx::AssertSqlSafe(select_sql.as_str()))
            .bind(cutoff)
            .bind(MAX_STUCK_PER_TABLE)
            .fetch_all(&deps.pool)
            .await
            .map_err(failed)?;

        for row in rows {
            if deadline.has_passed() {
                break;
            }
            let id: Uuid = row.try_get("_id").map_err(failed)?;
            let version: i32 = row.try_get("version").map_err(failed)?;
            let has_pages: Option<bool> = row.try_get("hasPages").map_err(failed)?;
            let msg = if has_pages.unwrap_or(false) {
                INTERRUPTED_RESUMES_MESSAGE
            } else {
                INTERRUPTED_RESENDS_MESSAGE
            };

            let update_sql = format!(
                r#"UPDATE "{table}"
                   SET "{status}" = 'Failed',
                       "{msg_col}" = $3,
                       "version" = "version" + 1,
                       "updatedAt" = NOW()
                   WHERE "_id" = $1
                     AND "version" = $2
                     AND "{status}" = 'InProgress'
                     AND "deletedAt" IS NULL"#,
                table = spec.table,
                status = spec.status_col,
                msg_col = spec.message_col,
            );
            let res = sqlx::query(sqlx::AssertSqlSafe(update_sql.as_str()))
                .bind(id)
                .bind(version)
                .bind(msg)
                .execute(&deps.pool)
                .await
                .map_err(failed)?;
            failed_count = failed_count.saturating_add(res.rows_affected());
        }
    }

    Ok(failed_count)
}
