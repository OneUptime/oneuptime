//! One read of a tenant, in passes: each log has a share of the bounds of its own, so a busy one
//! cannot starve the others. Directory changes come first (few, and the ones that matter most),
//! then sign-ins, risk detections, background and app sign-ins, and last the Microsoft 365 audit
//! log.
//!
//! - Graph lists newest first and documents no other order, so a pass that stops early cannot say
//!   where the next goes on from: the poller reads a shorter window from the same start.
//! - Directory changes and sign-ins are the connection's own: the run fails without them. Every
//!   later pass is an addition. A permission or a licence it lacks is a warning, as reading the
//!   window again would not mend it; a failure that may not come again leaves the window to be
//!   read again.

use super::client::{Content, EntraClient, GraphLog, Page, CONTENT_TYPES, PAGE_SIZE};
use super::remedies::{graph_remediation, microsoft_365_remediation};
use crate::{
    iso, CheckStatus, ConnectorCheck, ConnectorError, ConnectorSample, FetchFailureSummary,
    FetchOptions, FetchPurpose, FetchResult, FetchWindow,
};
use chrono::{Duration, Utc};
use ou_security::connector_normalizers::microsoft_365_audit::read_record;
use ou_security::connector_normalizers::microsoft_entra_id::{self as entra, EntraLog};
use ou_security::log_parsers::json::JsObject;
use ou_security::record_reading::SecurityRecordReading;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::time::{Duration as StdDuration, Instant};

/// Requests the Microsoft 365 pass sends at most: for its subscriptions, its lists of content and
/// every item of it.
pub(super) const AUDIT_REQUESTS: u64 = 120;
/// Records it imports at most.
const AUDIT_RECORDS: usize = 10_000;
/// How long a read may take: its job has ten minutes, and what it read is stored after it.
pub(super) const MAX_DURATION: StdDuration = StdDuration::from_secs(4 * 60);

/// The Management API has a week of content, and refuses a read that starts before it: a few
/// minutes less, for a window that starts right on the edge.
const AUDIT_AGE_MINUTES: i64 = 7 * 24 * 60 - 5;
const FIRST_CONTENT: &str =
    "Microsoft makes the first records of a new subscription available within 12 hours.";
const UNORDERED: &str =
    "Microsoft Graph lists them newest first, so this run cannot name a point to resume from.";
const UNSUBSCRIBED: &str =
    "A Microsoft 365 content type could not be subscribed to and was not read.";

pub(super) const AUDIT_CHECK: (&str, &str) =
    ("read-microsoft-365", "Read the Microsoft 365 audit log");

/// What a log's pass is called, and what its records are.
pub(super) fn names_of(log: GraphLog) -> (&'static str, &'static str, &'static str) {
    match log {
        GraphLog::DirectoryAudits => (
            "read-directory-audits",
            "Read directory changes",
            "directory changes",
        ),
        GraphLog::SignIns => ("read-sign-ins", "Read sign-ins", "sign-ins"),
        GraphLog::RiskDetections => (
            "read-risk-detections",
            "Read risk detections",
            "risk detections",
        ),
        GraphLog::BackgroundSignIns => (
            "read-background-sign-ins",
            "Read background sign-ins",
            "background sign-ins",
        ),
        GraphLog::AppSignIns => ("read-app-sign-ins", "Read app sign-ins", "app sign-ins"),
    }
}

/// What a run keeps a log's count under.
fn detail_of(log: GraphLog) -> &'static str {
    match log {
        GraphLog::DirectoryAudits => "directoryAudits",
        GraphLog::SignIns => "signIns",
        GraphLog::RiskDetections => "riskDetections",
        GraphLog::BackgroundSignIns => "nonInteractiveSignIns",
        GraphLog::AppSignIns => "servicePrincipalSignIns",
    }
}

/// The pages of a log one read takes at most. Apps sign in far more often than people do, and
/// only what failed of theirs is kept.
const fn pages_of(log: GraphLog) -> u64 {
    match log {
        GraphLog::DirectoryAudits | GraphLog::BackgroundSignIns | GraphLog::AppSignIns => 10,
        GraphLog::SignIns => 20,
        GraphLog::RiskDetections => 4,
    }
}

/// What a connection reads besides its sign-ins and directory changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Reads {
    pub background: bool,
    pub microsoft_365: bool,
}

impl Reads {
    /// The logs of Graph's, in order.
    pub(super) fn logs(self) -> Vec<GraphLog> {
        let mut logs = vec![
            GraphLog::DirectoryAudits,
            GraphLog::SignIns,
            GraphLog::RiskDetections,
        ];
        if self.background {
            logs.extend([GraphLog::BackgroundSignIns, GraphLog::AppSignIns]);
        }
        logs
    }

    /// The requests and the records its passes take at most, all together.
    pub(super) fn bounds(self) -> (u64, usize) {
        let pages: u64 = self.logs().into_iter().map(pages_of).sum();
        let records = usize::try_from(pages).unwrap_or(0) * PAGE_SIZE;
        if self.microsoft_365 {
            (pages + AUDIT_REQUESTS, records + AUDIT_RECORDS)
        } else {
            (pages, records)
        }
    }
}

/// A pass's share of a read's bounds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Share {
    requests: u64,
    records: usize,
}

/// Cuts the passes' bounds alike when a read has less than all of them.
struct Shares {
    of_requests: f64,
    of_records: f64,
}

impl Shares {
    fn of(reads: Reads, options: &FetchOptions) -> Self {
        let (requests, records) = reads.bounds();
        Self {
            of_requests: (options.max_requests as f64 / requests as f64).min(1.0),
            of_records: (options.max_events as f64 / records as f64).min(1.0),
        }
    }

    fn cut(&self, requests: u64, records: usize) -> Share {
        Share {
            requests: ((requests as f64 * self.of_requests) as u64).max(1),
            records: ((records as f64 * self.of_records) as usize).max(1),
        }
    }
}

/// What stopped a pass before the end of its window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stop {
    Requests,
    Records,
    Time,
}

impl Stop {
    fn said(self) -> &'static str {
        match self {
            Self::Requests => "the per-run request limit",
            Self::Records => "the per-run record limit",
            Self::Time => "the per-run time limit",
        }
    }
}

/// A failure reading the window again may not meet: throttling, Microsoft's own errors, an answer
/// that never came.
pub(super) fn is_transient(error: &ConnectorError) -> bool {
    match error.status() {
        Some(status) => {
            status == 429 || status >= 500 || matches!(error.code(), Some("AF50000" | "AF429"))
        }
        None => true,
    }
}

/// Whether Graph refused a log for the tenant having no Microsoft Entra ID P1 or P2.
pub(super) fn needs_premium(error: &ConnectorError) -> bool {
    error.status() == Some(403)
        && error.code() == Some("Authentication_RequestFromNonPremiumTenantOrB2CTenant")
}

/// A log's record as a reading; `None` for one the connection reads and does not keep: a risk that
/// is none any more, a sign-in of an app that worked.
pub(super) fn reading_of(log: GraphLog, record: &JsObject) -> Option<SecurityRecordReading> {
    match log {
        GraphLog::DirectoryAudits => Some(entra::read_directory_audit(record)),
        GraphLog::SignIns => Some(entra::read_sign_in(record, EntraLog::SignInLogs)),
        GraphLog::RiskDetections => entra::read_risk(record, EntraLog::UserRiskEvents),
        GraphLog::BackgroundSignIns => {
            entra::read_background_sign_in(record, EntraLog::NonInteractiveUserSignInLogs)
        }
        GraphLog::AppSignIns => {
            entra::read_background_sign_in(record, EntraLog::ServicePrincipalSignInLogs)
        }
    }
}

fn is_record_of(log: GraphLog, record: &JsObject) -> bool {
    match log {
        GraphLog::DirectoryAudits => entra::is_directory_audit(record),
        GraphLog::RiskDetections => entra::is_risk_detection(record),
        _ => entra::is_sign_in(record),
    }
}

/// One read, and what its passes made of it.
struct Read<'a> {
    client: &'a EntraClient,
    window: FetchWindow,
    started: Instant,
    max_duration: StdDuration,
    sample_limit: usize,
    /// Graph pages newest first, so a record made meanwhile can push one onto the next page.
    seen: HashSet<String>,
    result: FetchResult,
    details: Map<String, Value>,
}

/// Reads `window` of the tenant (`fetchEvents`).
pub(super) async fn read(
    client: &EntraClient,
    reads: Reads,
    window: FetchWindow,
    options: &FetchOptions,
) -> Result<FetchResult, ConnectorError> {
    let reads = Reads {
        // The audit log is listed by when Microsoft made each item available, which is what a poll
        // goes by: none of it is late, so a late sweep does not download it again.
        microsoft_365: reads.microsoft_365 && options.purpose != FetchPurpose::LateSweep,
        ..reads
    };
    let shares = Shares::of(reads, options);
    let mut read = Read {
        client,
        window,
        started: Instant::now(),
        max_duration: options.max_duration.unwrap_or(MAX_DURATION),
        sample_limit: options.sample_limit,
        seen: HashSet::new(),
        result: FetchResult {
            complete: true,
            ..FetchResult::default()
        },
        details: Map::new(),
    };
    for log in reads.logs() {
        let pages = pages_of(log);
        let share = shares.cut(pages, usize::try_from(pages).unwrap_or(0) * PAGE_SIZE);
        if matches!(log, GraphLog::DirectoryAudits | GraphLog::SignIns) {
            read.own_log(log, share).await?;
        } else {
            read.added_log(log, share).await;
        }
    }
    if reads.microsoft_365 {
        let share = shares.cut(AUDIT_REQUESTS, AUDIT_RECORDS);
        read.audit_log(share).await;
    }
    read.result.request_count = client.request_count();
    read.result.details = Some(read.details);
    Ok(read.result)
}

impl Read<'_> {
    fn is_out_of_time(&self) -> bool {
        self.started.elapsed() >= self.max_duration
    }

    /// Reads a log the run fails without, saying which passes ran when it does.
    async fn own_log(&mut self, log: GraphLog, share: Share) -> Result<(), ConnectorError> {
        let started = Instant::now();
        let Err(error) = self.log(log, share).await else {
            return Ok(());
        };
        let (key, name, _) = names_of(log);
        if log == GraphLog::SignIns && needs_premium(&error) {
            self.details.insert(
                "signInsUnavailable".to_owned(),
                "premium-license-required".into(),
            );
            self.result.warnings.push("Sign-ins were not read: this tenant has no Microsoft Entra ID P1 or P2 license, and Microsoft Graph gives out sign-ins only to tenants that do. Directory changes were still read.".to_owned());
            self.result.checks.push(
                ConnectorCheck::new(key, name, CheckStatus::Warn, started, "Sign-ins need Microsoft Entra ID P1 or P2, which this tenant does not have.")
                    .with_remediation("Sign-ins are imported from the first poll after the tenant has Microsoft Entra ID P1 or P2 (included in Microsoft 365 E3 and E5, and Business Premium)."),
            );
            return Ok(());
        }
        let mut checks = std::mem::take(&mut self.result.checks);
        checks.push(ConnectorCheck::new(
            key,
            name,
            CheckStatus::Fail,
            started,
            error.message(),
        ));
        let summary = FetchFailureSummary {
            warnings: std::mem::take(&mut self.result.warnings),
            request_count: self.client.request_count(),
            fetched_count: self.result.fetched_count,
            details: Some(std::mem::take(&mut self.details)),
        };
        Err(error.with_checks(checks).with_summary(summary))
    }

    /// Reads a log that adds to the connection's own: what stops it is a warning of its own.
    async fn added_log(&mut self, log: GraphLog, share: Share) {
        let started = Instant::now();
        let Err(error) = self.log(log, share).await else {
            return;
        };
        let (key, name, noun) = names_of(log);
        let is_transient = is_transient(&error);
        let why = if is_transient {
            "transient-failure"
        } else if needs_premium(&error) {
            "premium-license-required"
        } else {
            "refused"
        };
        self.details
            .insert(format!("{}Unavailable", detail_of(log)), why.into());
        self.result.complete &= !is_transient;
        let then = if is_transient {
            "The window is read again on the next poll."
        } else {
            "The connection's other records were still read."
        };
        let message = error.message();
        self.result.warnings.push(format!(
            "{}{} were not read: {message} {then}",
            noun[..1].to_uppercase(),
            &noun[1..]
        ));
        self.result.checks.push(
            ConnectorCheck::new(key, name, CheckStatus::Warn, started, message)
                .with_remediation(graph_remediation(&error, log, self.client.cloud)),
        );
    }

    /// One log over the window, page after page, within its share.
    async fn log(&mut self, log: GraphLog, share: Share) -> Result<(), ConnectorError> {
        let (key, name, noun) = names_of(log);
        let started = Instant::now();
        let (mut pages, mut records) = (0, 0);
        let mut next: Option<String> = None;
        let stopped = loop {
            if pages >= share.requests {
                break Some(Stop::Requests);
            }
            if self.is_out_of_time() {
                break Some(Stop::Time);
            }
            let page: Page = match next.take() {
                Some(url) => self.client.page_at(log, url).await?,
                None => {
                    let size = share.records.min(PAGE_SIZE);
                    self.client.first_page(log, self.window, size).await?
                }
            };
            pages += 1;
            let room = share.records - records;
            let is_cut = page.records.len() > room;
            let is_empty = page.records.is_empty();
            for record in page.records.iter().take(room) {
                records += 1;
                self.keep(log, record);
            }
            if is_cut {
                break Some(Stop::Records);
            }
            next = page.next;
            if next.is_none() || is_empty {
                break None;
            }
        };

        self.details
            .insert(detail_of(log).to_owned(), records.into());
        let mut said = format!("{records} {noun} returned for the window");
        let mut status = CheckStatus::Pass;
        if let Some(stop) = stopped {
            status = CheckStatus::Warn;
            said = format!("{said}; the read stopped at {}", stop.said());
            self.result.complete = false;
            let plural = if pages == 1 { "" } else { "s" };
            self.result.warnings.push(format!("Stopped reading {noun} after {records} records in {pages} page{plural} ({}) before reading the whole window. {UNORDERED}", stop.said()));
        }
        self.result.checks.push(ConnectorCheck::new(
            key,
            name,
            status,
            started,
            format!("{said}."),
        ));
        Ok(())
    }

    fn keep(&mut self, log: GraphLog, record: &JsObject) {
        if !is_record_of(log, record) {
            self.result.fetched_count += 1;
            self.result.rejected_count += 1;
            return;
        }
        // One left out on purpose is counted nowhere.
        if let Some(reading) = reading_of(log, record) {
            self.add(reading, record, log.created(record));
        }
    }

    /// Keeps a reading as an event, unless this read has it already: whether it did.
    fn add(
        &mut self,
        reading: SecurityRecordReading,
        raw: &JsObject,
        created_time: Option<String>,
    ) -> bool {
        let event = reading.into_event(entra::VENDOR_NAME, entra::PRODUCT_NAME, raw);
        if !self.seen.insert(event.event_uid.clone()) {
            return false;
        }
        self.result.fetched_count += 1;
        if self.result.samples.len() < self.sample_limit {
            self.result.samples.push(ConnectorSample {
                id: event.event_uid.clone(),
                title: event.message.clone(),
                severity: event.severity_name.clone(),
                created_time,
                event_time: Some(iso(event.time)),
                is_alert: None,
            });
        }
        self.result.events.push(event);
        true
    }

    /// The Microsoft 365 audit log over the window (`microsoft365Pass`).
    async fn audit_log(&mut self, share: Share) {
        let started = Instant::now();
        let mut audit = Audit {
            share,
            ..Audit::default()
        };
        let read = self.audit(&mut audit).await;
        let mut kept = json!({
            "contentBlobs": audit.items,
            "recordsRead": audit.records,
            "recordsImported": audit.imported,
            "requests": audit.requests,
        });
        if !audit.subscribed.is_empty() {
            kept["subscriptionsStarted"] = audit.subscribed.join(", ").into();
        }
        self.details.insert("microsoft365".to_owned(), kept);
        let unsubscribed = audit
            .unreadable
            .iter()
            .map(|why| format!("{UNSUBSCRIBED} {why}"));
        self.result.warnings.extend(unsubscribed);

        let made = |status, said: String| {
            ConnectorCheck::new(AUDIT_CHECK.0, AUDIT_CHECK.1, status, started, said)
        };
        let cloud = self.client.cloud;
        let stopped = match read {
            Ok(()) => audit.stopped,
            Err(error) => {
                let message = error.message();
                let is_transient = is_transient(&error);
                self.result.complete &= !is_transient;
                let then = if is_transient {
                    " The window is read again on the next poll."
                } else {
                    ""
                };
                self.result.warnings.push(format!("The Microsoft 365 audit log was not read to the end of the window: {message}{then}"));
                self.result.checks.push(
                    made(CheckStatus::Warn, message.to_owned())
                        .with_remediation(microsoft_365_remediation(Some(&error), cloud)),
                );
                return;
            }
        };
        let items = format!(
            "{} content blob{}",
            audit.items,
            if audit.items == 1 { "" } else { "s" }
        );
        if let Some(stop) = stopped {
            self.result.complete = false;
            self.result.warnings.push(format!("Stopped reading the Microsoft 365 audit log after {items} ({}) before reading the whole window.", stop.said()));
        }
        let note = if audit.subscribed.is_empty() {
            String::new()
        } else {
            format!(
                " Subscribed to {} on this run. {FIRST_CONTENT}",
                audit.subscribed.join(", ")
            )
        };
        let status = if stopped.is_some() || !audit.unreadable.is_empty() {
            CheckStatus::Warn
        } else {
            CheckStatus::Pass
        };
        let check = made(
            status,
            format!(
                "{} of {} audit records in {items} are activity a security team acts on.{note}",
                audit.imported, audit.records
            ),
        );
        self.result.checks.push(if audit.unreadable.is_empty() {
            check
        } else {
            check.with_remediation(microsoft_365_remediation(None, cloud))
        });
    }

    async fn audit(&mut self, audit: &mut Audit) -> Result<(), ConnectorError> {
        let now = Utc::now();
        let oldest = now - Duration::minutes(AUDIT_AGE_MINUTES);
        if self.window.start < oldest {
            self.result.warnings.push(format!("The Microsoft 365 audit log keeps content for 7 days, so the part of the window before {} was not read from it.", iso(oldest)));
        }
        let (start, end) = (self.window.start.max(oldest), self.window.end.min(now));

        if !self.may_ask(audit) {
            return Ok(());
        }
        let subscribed = self.client.subscribed().await?;
        let mut readable: Vec<&'static str> = Vec::new();
        for kind in CONTENT_TYPES {
            if subscribed.contains(&kind) {
                readable.push(kind);
                continue;
            }
            if !self.may_ask(audit) {
                return Ok(());
            }
            match self.client.subscribe(kind).await {
                Ok(()) => {
                    audit.subscribed.push(kind);
                    readable.push(kind);
                }
                Err(error) if is_transient(&error) => return Err(error),
                Err(error) => audit.unreadable.push(format!("{kind}: {error}")),
            }
        }
        for kind in readable {
            let mut from = start;
            while from < end {
                let to = end.min(from + Duration::days(1));
                let day = FetchWindow {
                    start: from,
                    end: to,
                };
                if !self.content(audit, kind, day).await? {
                    return Ok(());
                }
                from = to;
            }
        }
        Ok(())
    }

    /// Whether the pass may send one more request, which counts it.
    fn may_ask(&self, audit: &mut Audit) -> bool {
        audit.stopped = if audit.requests >= audit.share.requests {
            Some(Stop::Requests)
        } else if self.is_out_of_time() {
            Some(Stop::Time)
        } else {
            audit.requests += 1;
            None
        };
        audit.stopped.is_none()
    }

    /// The content of `kind` in `day`: whether it was read to its end.
    async fn content(
        &mut self,
        audit: &mut Audit,
        kind: &str,
        day: FetchWindow,
    ) -> Result<bool, ConnectorError> {
        let mut next = Some(self.client.content_url(kind, day));
        while let Some(url) = next {
            if !self.may_ask(audit) {
                return Ok(false);
            }
            let (contents, after) = self.client.content_at(url).await?;
            next = after;
            for content in &contents {
                if !self.may_ask(audit) {
                    return Ok(false);
                }
                let records = self.client.records_of(content).await?;
                audit.items += 1;
                if !self.keep_audit_records(audit, kind, content, &records) {
                    audit.stopped = Some(Stop::Records);
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    /// Keeps what a security team acts on of an item's records, the rest only counted: whether
    /// there was room for it.
    fn keep_audit_records(
        &mut self,
        audit: &mut Audit,
        kind: &str,
        content: &Content,
        records: &[JsObject],
    ) -> bool {
        for record in records {
            audit.records += 1;
            let Some(reading) = read_record(record, kind) else {
                continue;
            };
            if audit.imported >= audit.share.records {
                return false;
            }
            let created = Some(content.created.clone()).filter(|created| !created.is_empty());
            audit.imported += usize::from(self.add(reading, record, created));
        }
        true
    }
}

/// What the Microsoft 365 pass did.
#[derive(Default)]
struct Audit {
    share: Share,
    requests: u64,
    items: usize,
    records: usize,
    imported: usize,
    stopped: Option<Stop>,
    /// The content types it subscribed to.
    subscribed: Vec<&'static str>,
    /// Those that could not be, and why.
    unreadable: Vec<String>,
}
