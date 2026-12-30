//! One read of a Google Workspace: its applications' logs one after the other, each with a budget
//! of its own, so a busy one cannot starve the others.
//!
//! Google lists activities by when they happened, newest first. So a read that stops early cannot
//! say where the next goes on from - the poller reads a shorter window from the same start - and
//! there is no telling when an activity became readable: its logs are minutes to hours late, by
//! application (<https://support.google.com/a/answer/7061566>). What is late is read again, each
//! log as far back as Google says it is:
//!
//! - sign-ins, changes, single sign-on and Drive are minutes late: the overlap of two polls has
//!   them;
//! - accounts' security settings are tens of minutes late, and few: each poll reads them from an
//!   hour before its cursor;
//! - what is up to two hours late, the poller's own sweep reads once an hour;
//! - apps' tokens can be hours late: four times a day a poll reads the day before its window for
//!   them, with a budget of its own. It is an addition: what stops it is a warning, and leaves no
//!   window unread.

use super::client::{Application, Page, WorkspaceClient, PAGE_SIZE};
use super::remedies::{drive_remediation, remediation};
use crate::catalog::Provider;
use crate::{
    iso, CheckStatus, ConnectorCheck, ConnectorError, ConnectorSample, FetchFailureSummary,
    FetchOptions, FetchPurpose, FetchResult, FetchWindow,
};
use chrono::{DateTime, Duration};
use ou_security::connector_normalizers::google_workspace as normalizer;
use ou_security::log_parsers::json::JsObject;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::time::{Duration as StdDuration, Instant};

/// How long a read may take: its job has ten minutes, and what it read is stored after it.
pub(super) const MAX_DURATION: StdDuration = StdDuration::from_secs(4 * 60);

pub(super) const READ_CHECK: (&str, &str) = ("read-audit-logs", "Read the audit logs");
pub(super) const DRIVE_CHECK: (&str, &str) = ("read-drive", "Read Drive activity");
const LATE_CHECK: (&str, &str) = ("read-late-activity", "Read late OAuth token activity");

/// How often a poll reads late tokens, how far back, and how much.
const LATE_EVERY_HOURS: i64 = 6;
const LATE_LOOK_BACK_HOURS: i64 = 24;
const LATE_PAGES: u64 = 5;
/// How far before its cursor a poll reads accounts' security settings.
const ACCOUNTS_LOOK_BACK_MINUTES: i64 = 60;

/// The applications read besides Drive, in order.
const APPLICATIONS: [Application; 5] = [
    Application::Admin,
    Application::Login,
    Application::Token,
    Application::Saml,
    Application::UserAccounts,
];

/// What an application's activities are called in a warning, and in a list of counts.
fn nouns(application: Application) -> (&'static str, &'static str) {
    match application {
        Application::Admin => ("admin activity", "admin"),
        Application::Login => ("sign-in activity", "sign-ins"),
        Application::Token => ("OAuth token activity", "OAuth tokens"),
        Application::Saml => ("SAML sign-in activity", "SAML"),
        Application::UserAccounts => ("account security activity", "account security"),
        Application::Drive => ("Drive activity", "Drive"),
    }
}

/// The pages of a listing one read takes at most. Each Drive event is a listing of its own, as
/// Drive logs every file anyone opens.
const fn pages_of(application: Application) -> u64 {
    match application {
        Application::Login => 10,
        Application::Admin | Application::Token | Application::Saml => 5,
        Application::UserAccounts => 3,
        Application::Drive => 4,
    }
}

/// The pages a read takes at most, besides the late tokens'.
fn planned_pages(reads_drive: bool) -> u64 {
    let drive = if reads_drive {
        normalizer::DRIVE_EVENTS.len() as u64 * pages_of(Application::Drive)
    } else {
        0
    };
    APPLICATIONS.into_iter().map(pages_of).sum::<u64>() + drive
}

/// The bounds of a read of everything: every listing's, the late tokens' among them.
pub(super) fn bounds() -> (u64, usize) {
    let pages = planned_pages(true) + LATE_PAGES;
    (pages, usize::try_from(pages).unwrap_or(0) * PAGE_SIZE)
}

/// Where the poll before this one stopped: a window starts the catalog's overlap before it.
fn cursor_of(window: FetchWindow) -> DateTime<chrono::Utc> {
    let overlap = Provider::GoogleWorkspace
        .definition()
        .cursor_overlap_in_minutes;
    window.start + Duration::minutes(overlap)
}

/// Whether a read goes on from a poll before it, and is not a first one's whole day.
fn follows_a_poll(window: FetchWindow, purpose: FetchPurpose) -> bool {
    purpose == FetchPurpose::Poll && window.end - window.start < Duration::days(1)
}

/// The stretch a poll reads late tokens of, when it does: when its new ground takes in a sixth
/// hour of the day. Polls follow each other, so one does for each, whatever the interval.
fn late_window(window: FetchWindow, purpose: FetchPurpose) -> Option<FetchWindow> {
    let cursor = cursor_of(window);
    let every = LATE_EVERY_HOURS * 3_600_000;
    let beat = window.end.timestamp_millis().div_euclid(every) * every;
    let has_beat = (cursor.timestamp_millis()..window.end.timestamp_millis()).contains(&beat);
    (follows_a_poll(window, purpose) && has_beat).then(|| FetchWindow {
        start: cursor - Duration::hours(LATE_LOOK_BACK_HOURS),
        end: window.start,
    })
}

/// The stretch an application is listed over: the window, from further back for accounts'
/// security settings.
fn listing_window(
    application: Application,
    window: FetchWindow,
    purpose: FetchPurpose,
) -> FetchWindow {
    if application != Application::UserAccounts || !follows_a_poll(window, purpose) {
        return window;
    }
    let start = cursor_of(window) - Duration::minutes(ACCOUNTS_LOOK_BACK_MINUTES);
    FetchWindow {
        start: start.min(window.start),
        end: window.end,
    }
}

/// How much of a listing is read.
#[derive(Debug, Clone, Copy)]
struct Budget {
    pages: u64,
    activities: usize,
}

/// What a listing read: how many activities, and what stopped it before its end.
struct Listed {
    activities: usize,
    stopped: Option<&'static str>,
}

impl Listed {
    /// What was stopped where, in words.
    fn stop(&self, what: &str) -> Option<String> {
        self.stopped
            .map(|why| format!("{what} after {} activities ({why})", self.activities))
    }
}

/// One read, and what its listings made of it.
struct Read<'a> {
    client: &'a WorkspaceClient,
    started: Instant,
    max_duration: StdDuration,
    sample_limit: usize,
    /// The same activity comes back from listings and pages that overlap.
    seen: HashSet<String>,
    result: FetchResult,
    /// Activities read of each application, kept or not.
    read: Map<String, Value>,
}

/// Reads `window` (`fetchEvents`).
pub(super) async fn read(
    client: &WorkspaceClient,
    reads_drive: bool,
    window: FetchWindow,
    options: &FetchOptions,
) -> Result<FetchResult, ConnectorError> {
    let planned = planned_pages(reads_drive);
    let of_pages = (options.max_requests as f64 / planned as f64).min(1.0);
    let of_activities = (options.max_events as f64 / (planned as f64 * PAGE_SIZE as f64)).min(1.0);
    let budget = |application: Application| {
        let pages = pages_of(application) as f64;
        Budget {
            pages: ((pages * of_pages) as u64).max(1),
            activities: ((pages * PAGE_SIZE as f64 * of_activities) as usize).max(1),
        }
    };
    let mut read = Read {
        client,
        started: Instant::now(),
        max_duration: options.max_duration.unwrap_or(MAX_DURATION),
        sample_limit: options.sample_limit,
        seen: HashSet::new(),
        result: FetchResult {
            complete: true,
            ..FetchResult::default()
        },
        read: Map::new(),
    };

    let started = Instant::now();
    let mut stops = Vec::new();
    for application in APPLICATIONS {
        let window = listing_window(application, window, options.purpose);
        let listed = read
            .listing(application, None, window, budget(application))
            .await
            .map_err(|error| read.failed(error, READ_CHECK, started))?;
        stops.extend(read.account_for(application, None, &listed));
    }
    let counts: Vec<String> = APPLICATIONS
        .iter()
        .map(|application| {
            let count = read
                .read
                .get(application.name())
                .cloned()
                .unwrap_or(json!(0));
            format!("{} {count}", nouns(*application).1)
        })
        .collect();
    let said = format!("Activities read in the window: {}.", counts.join(", "));
    read.result
        .checks
        .push(checked(READ_CHECK, started, said, &stops));

    let late = late_window(window, options.purpose);
    let mut details = json!({ "basis": "activity-time" });
    if let Some(late) = late {
        let pages = ((LATE_PAGES as f64 * of_pages) as u64).max(1);
        let activities = read.late_tokens(late, pages).await;
        details["lateSweep"] = json!({
            "from": iso(late.start), "to": iso(late.end), "activitiesRead": activities
        });
    }
    if reads_drive {
        read.drive(window, budget(Application::Drive)).await?;
    }

    details["activitiesRead"] = Value::Object(std::mem::take(&mut read.read));
    read.result.details = details.as_object().cloned();
    read.result.request_count = client.request_count();
    Ok(read.result)
}

/// The check of what was read: a warning when something stopped it early.
fn checked(step: (&str, &str), started: Instant, said: String, stops: &[String]) -> ConnectorCheck {
    let (status, said) = if stops.is_empty() {
        (CheckStatus::Pass, said)
    } else {
        let said = format!("{said} Stopped early: {}.", stops.join("; "));
        (CheckStatus::Warn, said)
    };
    ConnectorCheck::new(step.0, step.1, status, started, said)
}

impl Read<'_> {
    /// `error` with what the listings before it had read: the run failed.
    fn failed(
        &mut self,
        error: ConnectorError,
        step: (&str, &str),
        started: Instant,
    ) -> ConnectorError {
        let mut checks = std::mem::take(&mut self.result.checks);
        checks.push(
            ConnectorCheck::new(step.0, step.1, CheckStatus::Fail, started, error.message())
                .with_remediation(remediation(&error)),
        );
        let read = json!({ "activitiesRead": self.read });
        let summary = FetchFailureSummary {
            warnings: std::mem::take(&mut self.result.warnings),
            request_count: self.client.request_count(),
            fetched_count: self.result.fetched_count,
            details: read.as_object().cloned(),
        };
        error.with_checks(checks).with_summary(summary)
    }

    /// Counts a listing of the window, which one stopped early leaves unread: in words, what
    /// stopped it.
    fn account_for(
        &mut self,
        application: Application,
        event: Option<&str>,
        listed: &Listed,
    ) -> Option<String> {
        let count = self
            .read
            .get(application.name())
            .and_then(Value::as_u64)
            .unwrap_or(0)
            + listed.activities as u64;
        self.read
            .insert(application.name().to_owned(), count.into());
        let what = match event {
            Some(event) => format!("{} ({event})", nouns(application).0),
            None => nouns(application).0.to_owned(),
        };
        let stop = listed.stop(&what)?;
        self.result.complete = false;
        self.result.warnings.push(format!("Stopped reading {stop} before reading the whole window. Google lists activities newest first, so this run cannot name a point to resume from."));
        Some(stop)
    }

    /// One listing over `window`, page after page, within `budget`.
    async fn listing(
        &mut self,
        application: Application,
        event: Option<&str>,
        window: FetchWindow,
        budget: Budget,
    ) -> Result<Listed, ConnectorError> {
        let size = budget.activities.min(PAGE_SIZE);
        let (mut pages, mut activities) = (0, 0);
        let mut next: Option<String> = None;
        let stopped = loop {
            if pages >= budget.pages {
                break Some("the per-run request limit");
            }
            if self.started.elapsed() >= self.max_duration {
                break Some("the per-run time limit");
            }
            let page: Page = self
                .client
                .activities(application, event, window, size, next.as_deref())
                .await?;
            pages += 1;
            let room = budget.activities - activities;
            let is_cut = page.activities.len() > room;
            let is_empty = page.activities.is_empty();
            for activity in page.activities.iter().take(room) {
                activities += 1;
                self.keep(activity);
            }
            if is_cut {
                break Some("the per-run record limit");
            }
            next = page.next;
            if next.is_none() || is_empty {
                break None;
            }
        };
        Ok(Listed {
            activities,
            stopped,
        })
    }

    fn keep(&mut self, activity: &JsObject) {
        if !normalizer::is_activity(activity) {
            self.result.fetched_count += 1;
            self.result.rejected_count += 1;
            return;
        }
        let before = self.result.events.len();
        for reading in normalizer::read_activity(activity) {
            let event =
                reading.into_event(normalizer::VENDOR_NAME, normalizer::PRODUCT_NAME, activity);
            if !self.seen.insert(event.event_uid.clone()) {
                continue;
            }
            if self.result.samples.len() < self.sample_limit {
                self.result.samples.push(ConnectorSample {
                    id: event.event_uid.clone(),
                    title: event.message.clone(),
                    severity: event.severity_name.clone(),
                    event_time: Some(iso(event.time)),
                    ..ConnectorSample::default()
                });
            }
            self.result.events.push(event);
        }
        // A sign-out is read and not kept, and so counted nowhere.
        if self.result.events.len() > before {
            self.result.fetched_count += 1;
        }
    }

    /// Reads what Google made readable late of apps' tokens: how many activities.
    async fn late_tokens(&mut self, window: FetchWindow, pages: u64) -> usize {
        let started = Instant::now();
        let before = self.result.events.len();
        let budget = Budget {
            pages,
            activities: usize::try_from(pages).unwrap_or(0) * PAGE_SIZE,
        };
        let noun = nouns(Application::Token).0;
        match self.listing(Application::Token, None, window, budget).await {
            Ok(listed) => {
                let stops: Vec<String> = listed.stop(noun).into_iter().collect();
                self.result.warnings.extend(stops.iter().map(|stop| {
                    format!("Stopped sweeping {stop}: the oldest of the day before the window were not read again. The window itself was read.")
                }));
                let count = listed.activities;
                let found = self.result.events.len() - before;
                let plural = if count == 1 { "activity" } else { "activities" };
                let said = format!("Read {noun} again from {} to {}, which Google can make readable hours late: {count} {plural}, {found} not in this run already; the ones imported before are skipped.", iso(window.start), iso(window.end));
                self.result
                    .checks
                    .push(checked(LATE_CHECK, started, said, &stops));
                count
            }
            Err(error) => {
                self.result
                    .warnings
                    .push(format!("Late {noun} was not read: {error}"));
                self.result.checks.push(
                    ConnectorCheck::new(
                        LATE_CHECK.0,
                        LATE_CHECK.1,
                        CheckStatus::Warn,
                        started,
                        error.message(),
                    )
                    .with_remediation(remediation(&error)),
                );
                0
            }
        }
    }

    /// Reads Drive's log, one listing for each event that is kept. It is an option, and needs an
    /// edition that has it: not being allowed it is a warning. Only Google failing on its side is
    /// worth reading the window again for.
    async fn drive(&mut self, window: FetchWindow, budget: Budget) -> Result<(), ConnectorError> {
        let started = Instant::now();
        let before = self.result.events.len();
        let mut stops = Vec::new();
        for event in normalizer::DRIVE_EVENTS {
            match self
                .listing(Application::Drive, Some(event), window, budget)
                .await
            {
                Ok(listed) => {
                    stops.extend(self.account_for(Application::Drive, Some(event), &listed));
                }
                Err(error) if is_transient(&error) => {
                    return Err(self.failed(error, DRIVE_CHECK, started));
                }
                Err(error) => {
                    self.result
                        .warnings
                        .push(format!("Drive activity was not read: {error}"));
                    self.result.checks.push(
                        ConnectorCheck::new(
                            DRIVE_CHECK.0,
                            DRIVE_CHECK.1,
                            CheckStatus::Warn,
                            started,
                            error.message(),
                        )
                        .with_remediation(drive_remediation(&error)),
                    );
                    return Ok(());
                }
            }
        }
        let imported = self.result.events.len() - before;
        let plural = if imported == 1 { "event" } else { "events" };
        let said = format!("{imported} Drive {plural} about sharing and downloads in the window.");
        self.result
            .checks
            .push(checked(DRIVE_CHECK, started, said, &stops));
        Ok(())
    }
}

/// A failure reading the window again may not meet: throttling, Google's own errors, an answer
/// that never came.
fn is_transient(error: &ConnectorError) -> bool {
    error
        .status()
        .is_none_or(|status| status == 429 || status >= 500)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<chrono::Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|at| at.to_utc())
            .unwrap_or_default()
    }

    fn window(start: &str, end: &str) -> FetchWindow {
        FetchWindow {
            start: at(start),
            end: at(end),
        }
    }

    #[test]
    fn late_tokens_are_read_by_one_poll_each_sixth_hour() {
        // A poll of five minutes, read from five before its cursor.
        let sweep = late_window(
            window("2026-11-02T11:53:00Z", "2026-11-02T12:03:00Z"),
            FetchPurpose::Poll,
        );
        assert_eq!(
            sweep,
            Some(window("2026-11-01T11:58:00Z", "2026-11-02T11:53:00Z"))
        );
        for (start, end, purpose) in [
            // The hour's start is the next poll's.
            (
                "2026-11-02T11:50:00Z",
                "2026-11-02T12:00:00Z",
                FetchPurpose::Poll,
            ),
            (
                "2026-11-02T12:58:00Z",
                "2026-11-02T13:08:00Z",
                FetchPurpose::Poll,
            ),
            // A first poll, and what a person asked for.
            (
                "2026-11-01T12:03:00Z",
                "2026-11-02T12:03:00Z",
                FetchPurpose::Poll,
            ),
            (
                "2026-11-02T11:53:00Z",
                "2026-11-02T12:03:00Z",
                FetchPurpose::Preview,
            ),
            (
                "2026-11-02T11:53:00Z",
                "2026-11-02T12:03:00Z",
                FetchPurpose::LateSweep,
            ),
        ] {
            assert_eq!(
                late_window(window(start, end), purpose),
                None,
                "{start} {end}"
            );
        }
        for interval in [1, 5, 60] {
            let (mut cursor, end) = (at("2026-11-02T00:01:00Z"), at("2026-11-03T00:01:00Z"));
            let mut sweeps = 0;
            while cursor + Duration::minutes(interval) <= end {
                let polled = FetchWindow {
                    start: cursor - Duration::minutes(5),
                    end: cursor + Duration::minutes(interval),
                };
                sweeps += usize::from(late_window(polled, FetchPurpose::Poll).is_some());
                cursor = polled.end;
            }
            assert_eq!(sweeps, 4, "every {interval} minutes");
        }
    }

    #[test]
    fn accounts_security_settings_are_read_from_an_hour_before_the_cursor() {
        let polled = window("2026-11-02T11:53:00Z", "2026-11-02T12:03:00Z");
        let of = |application| listing_window(application, polled, FetchPurpose::Poll);
        assert_eq!(of(Application::Login), polled);
        assert_eq!(
            of(Application::UserAccounts),
            window("2026-11-02T10:58:00Z", "2026-11-02T12:03:00Z")
        );
        let picked = listing_window(Application::UserAccounts, polled, FetchPurpose::Backfill);
        assert_eq!(picked, polled);
    }
}
