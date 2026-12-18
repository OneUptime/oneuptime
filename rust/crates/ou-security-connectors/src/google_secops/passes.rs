//! One read of a Google SecOps instance, in passes whose records are put together by their ids:
//!
//! 1. the detections of the project's rules, by when Google created them;
//! 2. those of Google's own (curated) rules, one search for each that found anything lately, the
//!    busiest first;
//! 3. the alerts view, by when what the alerts found happened;
//! 4. for a poll, the alerts view of the day before: an alert can be readable hours after its
//!    detection time, behind a cursor that only moves forward. It is an addition: what stops it is
//!    said, and holds no cursor.
//!
//! The searches and the alerts view have budgets of their own, so a burst one has to take apart
//! does not starve the other. What a person previews or imports is listed by detection time too:
//! that is the range they picked.

use super::client::{AlertsView, Basis, SecOpsClient, PAGE_SIZE};
use super::{is_optional, sample_of, times_of, CURATED_REMEDIATION};
use crate::{
    iso, CheckStatus, ConnectorCheck, ConnectorError, FetchFailureSummary, FetchOptions,
    FetchPurpose, FetchResult, FetchWindow,
};
use chrono::{DateTime, Duration, Utc};
use ou_security::connector_normalizers::google_secops as normalizer;
use ou_security::log_parsers::helpers::{content_hash_event_uid, read_string};
use ou_security::log_parsers::json::JsObject;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, VecDeque};
use std::time::{Duration as StdDuration, Instant};

/// The poll interval a connection that names none is read as having (`DEFAULT_POLL_INTERVAL_IN_MINUTES`).
const USUAL_POLL_INTERVAL_MINUTES: u32 = 5;
/// A detection created within one poll interval and this of what it found would have been
/// caught by a cursor over detection time; one created later is the very record that cursor
/// loses (`CREATION_LAG_GRACE_IN_MINUTES`).
const CREATION_LAG_GRACE_MINUTES: i64 = 1;

const SEARCH_PAGES: u64 = 20;
/// A ceiling for a tenant with many curated rules: a quiet one sends a request for each that found
/// anything.
const CURATED_REQUESTS: u64 = 200;
const ALERTS_REQUESTS: u64 = 16;
/// How long a read may take: its job has ten minutes, and what it read is stored after it.
const MAX_DURATION: StdDuration = StdDuration::from_secs(4 * 60);
/// The part of it the searches of curated rules may be spent in, so the alerts view has some.
const CURATED_TIME_SHARE: f64 = 0.6;
/// A detection of this week can have been counted on any day of it.
const COUNTED_BACK_DAYS: i64 = 7;
const LATE_ALERTS_HOURS: i64 = 24;
/// The alerts view has no pages: a stretch it cuts is read in halves, down to this.
const SHORTEST_STRETCH_SECONDS: i64 = 1;

/// The bounds of a read: every pass's, together.
pub(super) fn bounds() -> (u64, usize, StdDuration) {
    let requests = SEARCH_PAGES + CURATED_REQUESTS + ALERTS_REQUESTS;
    let records = usize::try_from(requests).unwrap_or(0) * PAGE_SIZE;
    (requests, records, MAX_DURATION)
}

/// What stopped a pass before it had read what it was for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stop {
    /// Its own budget.
    Requests,
    /// The read's.
    Total,
    Records,
    Time,
}

impl Stop {
    fn said(self) -> &'static str {
        match self {
            Self::Requests => "request budget",
            Self::Total => "per-run request limit",
            Self::Records => "per-run record limit",
            Self::Time => "poll time budget",
        }
    }
}

/// Whose budget a request is of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Kind {
    Search,
    Curated,
    Alerts,
}

/// What one pass did.
#[derive(Default)]
struct Pass {
    returned: usize,
    requests: u64,
    stopped: Option<Stop>,
    /// Whether Google itself left part of it out.
    left_unread: bool,
}

/// One read, and what its passes found.
struct Read<'a> {
    client: &'a SecOpsClient,
    alerting_only: bool,
    started: Instant,
    max_duration: StdDuration,
    max_requests: u64,
    max_records: usize,
    sent: HashMap<Kind, u64>,
    /// The records by their ids, in the order they came, and whether only the look at the day
    /// before found each.
    records: Vec<(JsObject, bool)>,
    known: HashMap<String, usize>,
    is_full: bool,
    complete: bool,
    warnings: Vec<String>,
    checks: Vec<ConnectorCheck>,
    /// What each source returned.
    sources: Map<String, Value>,
}

/// Reads `window` (`fetchEvents`).
pub(super) async fn read(
    client: &SecOpsClient,
    alerting_only: bool,
    window: FetchWindow,
    options: &FetchOptions,
) -> Result<FetchResult, ConnectorError> {
    let is_picked = matches!(
        options.purpose,
        FetchPurpose::Preview | FetchPurpose::Backfill
    );
    let (bases, by, basis): (&[Basis], _, _) = if is_picked {
        (
            &[Basis::Created, Basis::Detected],
            "created and detection time",
            "detection-time",
        )
    } else {
        (&[Basis::Created], "created time", "created-time")
    };
    // A bound of nothing is no bound given: the read's own is used (`readBound`).
    let (requests, records, duration) = bounds();
    let mut sources = Map::new();
    for source in ["ruleDetections", "curatedDetections", "alertsView"] {
        sources.insert(source.to_owned(), 0.into());
    }
    let mut read = Read {
        client,
        alerting_only,
        started: Instant::now(),
        max_duration: options
            .max_duration
            .filter(|most| most.as_millis() >= 1)
            .unwrap_or(duration),
        max_requests: Some(options.max_requests)
            .filter(|most| *most >= 1)
            .unwrap_or(requests),
        max_records: Some(options.max_events)
            .filter(|most| *most >= 1)
            .unwrap_or(records),
        sent: HashMap::new(),
        records: Vec::new(),
        known: HashMap::new(),
        is_full: false,
        complete: true,
        warnings: Vec::new(),
        checks: Vec::new(),
        sources,
    };
    let mut curated_rules = 0;
    let mut step = (
        "read-rule-detections",
        format!("Read rule detections by {by}"),
    );
    let mut started = Instant::now();
    let passes = async {
        let pass = read.search(window, bases, None).await?;
        let said = format!(
            "{} rule detections returned for the window by {by}.",
            pass.returned
        );
        read.sources
            .insert("ruleDetections".to_owned(), pass.returned.into());
        read.keep_pass(&step, started, &pass, said.clone(), said);

        step = (
            "read-curated-detections",
            format!("Read curated rule detections by {by}"),
        );
        started = Instant::now();
        match read.curated(window, bases).await {
            Ok((pass, rules, words)) => {
                curated_rules = rules;
                let said = format!(
                    "{} curated rule detections returned for the window by {by} ({words}).",
                    pass.returned
                );
                read.sources
                    .insert("curatedDetections".to_owned(), pass.returned.into());
                read.keep_pass(&step, started, &pass, said.clone(), said);
            }
            // A tenant without the entitlement to them: the others are still read.
            Err(error) if is_optional(&error) => {
                let status = error.status().unwrap_or(0);
                read.warnings.push(format!("Curated rule detections could not be read (HTTP {status}); this tenant may not have curated rule access. Rule detections and the alerts view were still read."));
                read.checks.push(
                    ConnectorCheck::new(
                        step.0,
                        &*step.1,
                        CheckStatus::Warn,
                        started,
                        error.message(),
                    )
                    .with_remediation(CURATED_REMEDIATION)
                    .with_details(json!({ "httpStatus": status })),
                );
            }
            Err(error) => return Err(error),
        }

        step = (
            "read-alerts-view",
            "Read alerts view by detection time".to_owned(),
        );
        started = Instant::now();
        let pass = read.alerts(window, !alerting_only, false).await?;
        let said = format!("{} alerts returned by detection time.", pass.returned);
        let whole = format!("{said} The configured Google SecOps instance is reachable and allows reading detections.");
        read.sources
            .insert("alertsView".to_owned(), pass.returned.into());
        read.keep_pass(&step, started, &pass, said, whole);

        let day_before = FetchWindow {
            start: window.end - Duration::hours(LATE_ALERTS_HOURS),
            end: window.start,
        };
        if !is_picked && day_before.start < day_before.end {
            read.late_alerts(day_before).await;
        }
        Ok::<_, ConnectorError>(())
    };
    if let Err(error) = passes.await {
        read.checks.push(ConnectorCheck::new(
            step.0,
            step.1,
            CheckStatus::Fail,
            started,
            error.message(),
        ));
        let details = json!({
            "basis": basis,
            "sourceCounts": read.sources,
            "includeNonAlertingDetections": !alerting_only,
        });
        let summary = FetchFailureSummary {
            warnings: std::mem::take(&mut read.warnings),
            request_count: read.requests(),
            fetched_count: read.records.len() as u64,
            details: details.as_object().cloned(),
        };
        return Err(error.with_checks(read.checks).with_summary(summary));
    }

    let lag = read.creation_lag(options.poll_interval_in_minutes);
    let mut result = FetchResult {
        fetched_count: read.records.len() as u64,
        complete: read.complete,
        request_count: read.requests(),
        ..FetchResult::default()
    };
    for (record, _) in &read.records {
        if !normalizer::is_recognized(record) {
            result.rejected_count += 1;
            continue;
        }
        let event = normalizer::normalize(record);
        if result.samples.len() < options.sample_limit {
            result.samples.push(sample_of(record, &event));
        }
        result.events.push(event);
    }
    let details = json!({
        "basis": basis,
        "sourceCounts": read.sources,
        "curatedRulesWithDetections": curated_rules,
        "creationLag": lag,
        "includeNonAlertingDetections": !alerting_only,
    });
    result.warnings = read.warnings;
    result.checks = read.checks;
    result.details = details.as_object().cloned();
    Ok(result)
}

impl Read<'_> {
    fn requests(&self) -> u64 {
        self.sent.values().sum()
    }

    fn warn(&mut self, warning: String) {
        if !self.warnings.contains(&warning) {
            self.warnings.push(warning);
        }
    }

    /// What keeps a pass of `kind` from sending one more request; none counts it as sent.
    fn stop(&mut self, kind: Kind) -> Option<Stop> {
        let budget = match kind {
            Kind::Search => SEARCH_PAGES,
            Kind::Curated => CURATED_REQUESTS,
            Kind::Alerts => ALERTS_REQUESTS,
        };
        let sent = self.sent.get(&kind).copied().unwrap_or(0);
        if sent >= budget {
            Some(Stop::Requests)
        } else if self.requests() >= self.max_requests {
            Some(Stop::Total)
        } else if self.is_full || self.records.len() >= self.max_records {
            Some(Stop::Records)
        } else if self.started.elapsed() >= self.max_duration {
            Some(Stop::Time)
        } else {
            self.sent.insert(kind, sent + 1);
            None
        }
    }

    /// Keeps `records`, the last copy of one that comes again: whether there was room for all.
    fn keep(&mut self, records: Vec<JsObject>, is_late: bool) -> bool {
        let mut has_room = true;
        for record in records {
            let id = match read_string(&record, "id") {
                id if id.is_empty() => content_hash_event_uid(&record),
                id => id,
            };
            if let Some(known) = self.known.get(&id).and_then(|at| self.records.get_mut(*at)) {
                known.0 = record;
            } else if self.records.len() >= self.max_records {
                has_room = false;
                if !is_late {
                    self.is_full = true;
                    self.complete = false;
                }
            } else {
                self.known.insert(id, self.records.len());
                self.records.push((record, is_late));
            }
        }
        has_room
    }

    /// The check of a pass: passed, stopped before it read it all, or never run.
    fn keep_pass(
        &mut self,
        step: &(&str, String),
        started: Instant,
        pass: &Pass,
        said: String,
        whole: String,
    ) {
        let name = &step.1;
        let (status, said) = match pass.stopped {
            Some(Stop::Time) if pass.requests == 0 => {
                self.warn(format!(
                    "{name} was not run: the poll time budget was spent."
                ));
                let said = "Not run: the poll time budget was spent.".to_owned();
                (CheckStatus::Skip, said)
            }
            Some(stop) => {
                let plural = if pass.requests == 1 { "" } else { "s" };
                let stopped = format!(
                    "stopped by the {} after {} request{plural}",
                    stop.said(),
                    pass.requests
                );
                self.warn(format!("{name} was {stopped}."));
                if pass.requests > 0 {
                    (CheckStatus::Warn, format!("{said} The pass was {stopped}."))
                } else {
                    let why = match stop {
                        Stop::Total => "The earlier passes used every request this run allows.",
                        Stop::Records => "The earlier passes collected every record this run allows.",
                        _ => "The passes that share this request budget spent it before this pass started.",
                    };
                    (CheckStatus::Skip, format!("Not run: {stopped}. {why}"))
                }
            }
            None if pass.left_unread => {
                let said = format!("{said} Google did not return part of the window.");
                (CheckStatus::Warn, said)
            }
            None => (CheckStatus::Pass, whole),
        };
        self.checks
            .push(ConnectorCheck::new(step.0, name, status, started, said));
    }

    /// Searches the detections of `window` by each of `bases`: of every rule, or of `curated`.
    async fn search(
        &mut self,
        window: FetchWindow,
        bases: &[Basis],
        curated: Option<&str>,
    ) -> Result<Pass, ConnectorError> {
        let kind = if curated.is_some() {
            Kind::Curated
        } else {
            Kind::Search
        };
        let mut pass = Pass::default();
        for basis in bases {
            let mut next: Option<String> = None;
            loop {
                if let Some(stop) = self.stop(kind) {
                    pass.stopped = Some(stop);
                    self.complete = false;
                    return Ok(pass);
                }
                pass.requests += 1;
                let page = self
                    .client
                    .search(
                        window,
                        *basis,
                        self.alerting_only,
                        PAGE_SIZE,
                        curated,
                        next.as_deref(),
                    )
                    .await?;
                pass.returned += page.detections.len();
                if !self.keep(page.detections, false) {
                    pass.stopped = Some(Stop::Records);
                    return Ok(pass);
                }
                if page.is_cut {
                    self.complete = false;
                    pass.left_unread = true;
                    let what = if curated.is_some() {
                        "curated rule detections"
                    } else {
                        "rule detections"
                    };
                    self.warn(format!("Google truncated a page of {what} by size for {} to {}, so part of the window was not read.", iso(window.start), iso(window.end)));
                }
                next = page.next;
                if next.is_none() {
                    break;
                }
            }
        }
        Ok(pass)
    }

    /// The detections of Google's own rules: what was read, how many of them found anything
    /// lately, and in words how many were searched.
    async fn curated(
        &mut self,
        window: FetchWindow,
        bases: &[Basis],
    ) -> Result<(Pass, usize, String), ConnectorError> {
        let mut pass = Pass::default();
        let words = |searched: usize, rules: usize, unreadable: usize| {
            let plural = if rules == 1 { "rule" } else { "rules" };
            let unread = if unreadable > 0 {
                format!(", {unreadable} could not be read")
            } else {
                String::new()
            };
            format!(
                "{searched} of {rules} curated {plural} with recent detections searched{unread}"
            )
        };
        if let Some(stop) = self.stop(Kind::Curated) {
            pass.stopped = Some(stop);
            self.complete = false;
            return Ok((pass, 0, words(0, 0, 0)));
        }
        pass.requests = 1;
        let counted = FetchWindow {
            start: window.start - Duration::days(COUNTED_BACK_DAYS),
            end: window.end,
        };
        let mut rules = self.client.curated_counts(counted).await?;
        // The busiest first: when a poll cannot search every rule, those most likely to have made
        // something new are the ones read.
        rules.sort_by(|one, other| {
            other
                .count
                .total_cmp(&one.count)
                .then_with(|| one.id.cmp(&other.id))
        });
        let (mut searched, mut unreadable) = (0, 0);
        for (index, rule) in rules.iter().map(|rule| rule.id.as_str()).enumerate() {
            let is_late = self.started.elapsed() >= self.max_duration.mul_f64(CURATED_TIME_SHARE);
            let before = self.sent.get(&Kind::Curated).copied().unwrap_or(0);
            // How many rules there are does not shrink with the window: those not reached are
            // said, and reading the window again would not reach them either.
            let stop = if before >= CURATED_REQUESTS {
                Some(Stop::Requests)
            } else if self.requests() >= self.max_requests {
                Some(Stop::Total)
            } else if self.is_full || self.records.len() >= self.max_records {
                Some(Stop::Records)
            } else if is_late {
                Some(Stop::Time)
            } else {
                None
            };
            if let Some(stop) = stop {
                pass.stopped = Some(stop);
                pass.left_unread = true;
                self.warn(format!("{} of {} curated rules with recent detections were not searched in this poll because the curated pass reached the {}; their detections created in this window were not imported. The rules with the most detections were searched first.", rules.len() - index, rules.len(), stop.said()));
                break;
            }
            match self.search(window, bases, Some(rule)).await {
                Ok(found) => {
                    pass.returned += found.returned;
                    pass.left_unread |= found.left_unread;
                    pass.stopped = found.stopped;
                }
                Err(error) if is_optional(&error) => {
                    unreadable += 1;
                    pass.left_unread = true;
                    self.warn(format!("Detections of curated rule {rule} could not be read (HTTP {}); the other curated rules were still read.", error.status().unwrap_or(0)));
                }
                Err(error) => return Err(error),
            }
            let after = self.sent.get(&Kind::Curated).copied().unwrap_or(0);
            searched += usize::from(after > before);
            pass.requests = after;
            if pass.stopped.is_some() {
                break;
            }
        }
        Ok((pass, rules.len(), words(searched, rules.len(), unreadable)))
    }

    /// The alerts view of `window`, a stretch it cuts read in halves: the older first, so a poll
    /// reads in order; for the look at the day before, the newer, as what is newest is missed.
    async fn alerts(
        &mut self,
        window: FetchWindow,
        with_others: bool,
        is_late: bool,
    ) -> Result<Pass, ConnectorError> {
        let mut pass = Pass::default();
        let mut pending = VecDeque::from([window]);
        let mut splits = 0;
        while let Some(stretch) = pending.pop_front() {
            if let Some(stop) = self.stop(Kind::Alerts) {
                pass.stopped = Some(stop);
                self.complete &= is_late;
                break;
            }
            pass.requests += 1;
            let view: AlertsView = self
                .client
                .alerts_view(stretch, PAGE_SIZE, with_others)
                .await?;
            pass.returned += view.alerts.len();
            if !self.keep(view.alerts, is_late) {
                pass.stopped = Some(Stop::Records);
                break;
            }
            let length = stretch.end - stretch.start;
            if view.is_cut && length > Duration::seconds(SHORTEST_STRETCH_SECONDS) {
                splits += 1;
                // In whole milliseconds, as JavaScript's dates are.
                let middle = (stretch.start.timestamp_millis() + stretch.end.timestamp_millis())
                    .div_euclid(2);
                let half = DateTime::from_timestamp_millis(middle).unwrap_or(stretch.start);
                let older = FetchWindow {
                    end: half,
                    ..stretch
                };
                let newer = FetchWindow {
                    start: half,
                    ..stretch
                };
                let (first, second) = if is_late {
                    (newer, older)
                } else {
                    (older, newer)
                };
                pending.push_front(second);
                pending.push_front(first);
            } else if view.is_cut || !view.is_complete {
                self.complete &= is_late;
                pass.left_unread = true;
                self.warn(if view.is_cut {
                    "Google still truncated a one-second window of the alerts view, so some alerts in it were not read."
                } else {
                    "Google ended an alerts view response without confirming it was complete."
                }
                .to_owned());
            }
        }
        if splits > 0 {
            let plural = if splits == 1 { "time" } else { "times" };
            self.warnings.push(format!("Google limited the alerts view response for {} to {}, so it was split into smaller windows {splits} {plural}.", iso(window.start), iso(window.end)));
        }
        Ok(pass)
    }

    async fn late_alerts(&mut self, window: FetchWindow) {
        let step = (
            "read-late-alerts-view",
            "Read late alerts by detection time".to_owned(),
        );
        let started = Instant::now();
        match self.alerts(window, false, true).await {
            Ok(pass) => {
                self.sources
                    .insert("lateAlertsView".to_owned(), pass.returned.into());
                let said = format!("{} alerts returned with a detection time from {} to {}, before the window, so alerts Google made readable after their detection time are imported.", pass.returned, iso(window.start), iso(window.end));
                self.keep_pass(&step, started, &pass, said.clone(), said);
            }
            Err(error) => {
                self.warn(format!("The late-alert sweep of the alerts view could not be read, so alerts Google made readable more than one poll after their detection time may be missing from this poll: {error}"));
                self.checks.push(
                    ConnectorCheck::new(step.0, step.1, CheckStatus::Warn, started, error.message())
                        .with_remediation("Polling continues and later polls sweep the same day again. If this repeats, check the alerts view permission and Chronicle quota for the service account."),
                );
            }
        }
    }

    /// How long after what it found each detection was created, for a person who wonders why a
    /// poll goes by the one and not the other (`measureCreationLag`). What only the look at the
    /// day before found was late by being found there, and is left out.
    fn creation_lag(&mut self, interval_minutes: u32) -> Value {
        let interval = match interval_minutes {
            0 => USUAL_POLL_INTERVAL_MINUTES,
            minutes => minutes,
        };
        let late_after = i64::from(interval.max(1)) + CREATION_LAG_GRACE_MINUTES;
        let lags: Vec<Duration> = self
            .records
            .iter()
            .filter(|(_, is_late)| !is_late)
            .filter_map(|(record, _)| {
                let (created, detected): (Option<DateTime<Utc>>, _) = times_of(record);
                Some(created? - detected?)
            })
            .collect();
        let most = lags.iter().max().copied().unwrap_or_default();
        let most = (most.num_milliseconds().max(0) as f64 / 60_000.0).round() as i64;
        let late = lags
            .iter()
            .filter(|lag| **lag > Duration::minutes(late_after))
            .count();
        if late > 0 {
            self.warnings.push(format!("{late} of {} detections were created more than {late_after} minutes after their detection time (up to {most} minutes). This is why the connector polls by created time: a cursor over detection time would already have moved past them.", lags.len()));
        }
        json!({ "measured": lags.len(), "lateCount": late, "maxLagMinutes": most })
    }
}
