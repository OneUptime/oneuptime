//! Billing a self-hosted OneUptime Enterprise installation bought on a cloud
//! marketplace - AWS Marketplace (EKS), Microsoft Marketplace (AKS) or Google
//! Cloud Marketplace (GKE) - by the user-hour, through that marketplace: Node's
//! `ee/Server/Marketplace` (`MarketplaceBilling.ts`, `MarketplaceUsageRun.ts`,
//! `MarketplaceBillingStore.ts`), over the state of
//! `Common/Types/EnterpriseLicense/EnterpriseMarketplaceBilling.ts`, kept in
//! `GlobalConfig.enterpriseMarketplaceBilling` as Node wrote it.
//!
//! - **observe**: every run notes how many users the installation has. An hour
//!   is billed at the most users seen in it, and only when a run saw the
//!   installation running in it. When a run lands in a later hour, the hour it
//!   watched becomes a report.
//! - **prepare**: which reports to send now. One the marketplace would think too
//!   old (AWS takes six hours, Microsoft 24) and that was never sent rides in the
//!   next report; one that was sent and never answered is not sent again (it may
//!   have been billed) and is counted as possibly unbilled. Nothing older than 30
//!   days is billed.
//! - **claim**: every attempt is written down BEFORE it is sent, so a report that
//!   may already have reached the marketplace is never folded into another one.
//! - **apply_outcome**: what the marketplace said - accepted (billed, and its word
//!   that the buyer is subscribed), not-entitled, too-old (rides in the next
//!   report), conflict (not billed), or setup / retry (sent again).

use crate::marketplace::{
    CloudMarketplaceKind, MarketplaceError, SelfHostedMarketplaceConfig,
    SelfHostedMarketplaceSetup, SELF_HOSTED_USAGE_LOCK_KEY, SELF_HOSTED_USAGE_LOCK_TTL,
};
use crate::marketplace_api::iso_millis;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, NaiveDate, NaiveDateTime, Timelike, Utc};
use ou_cache::DistributedLock;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::fmt;
use std::sync::Arc;

/// Usage older than this is not billed at all, however it was held up (30 days).
pub const MAX_BILLABLE_AGE_HOURS: i64 = 30 * 24;

/// The longest a stored message gets: they end up in the admin dialog and the log.
const MAX_MESSAGE_LENGTH: usize = 500;

/// What every line this billing logs starts with.
pub const SELF_HOSTED_BILLING_LOG_PREFIX: &str = "OneUptime Enterprise marketplace billing";

/// The hour being watched, and the most users seen in it so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObservedHour {
    /// The start of the hour, on the hour.
    pub start: DateTime<Utc>,
    /// The most users any run saw in it.
    pub max_users: u64,
}

/// A report not taken yet (`EnterpriseMarketplaceUsageReport`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingUsageReport {
    /// The start of the hour it is for, on the hour.
    pub hour_start: DateTime<Utc>,
    /// User-hours: the users seen in that hour, plus any carried from older hours.
    pub quantity: u64,
    /// The same for every attempt, so a retry is the same report to the marketplace.
    pub idempotency_key: String,
    /// How many times it was sent.
    pub attempts: u64,
    /// When it was first sent.
    pub first_attempt_at: Option<DateTime<Utc>>,
    /// What the marketplace last said of it.
    pub last_error: Option<String>,
}

/// The report the marketplace last took (`EnterpriseMarketplaceAcceptedReport`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcceptedUsageReport {
    /// The start of the hour it was for.
    pub hour_start: DateTime<Utc>,
    /// Its user-hours.
    pub quantity: u64,
    /// The marketplace's ID for it: a metering record, a usage event, an operation.
    pub report_id: String,
    /// When it was accepted.
    pub accepted_at: DateTime<Utc>,
}

/// How this installation bills its users through its marketplace
/// (`EnterpriseMarketplaceBillingState`, version 1), as stored.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SelfHostedUsageState {
    /// The marketplace it bills through; every state the run saves names one.
    pub marketplace: Option<CloudMarketplaceKind>,
    /// The hour being watched now.
    pub observed_hour: Option<ObservedHour>,
    /// Reports not taken yet, oldest first.
    pub pending_reports: Vec<PendingUsageReport>,
    /// Usage too old to report on its own, added to the next report made.
    pub carried_user_hours: u64,
    /// The report the marketplace last took.
    pub last_accepted_report: Option<AcceptedUsageReport>,
    /// When the marketplace last accepted a report: what licenses the installation.
    pub verified_at: Option<DateTime<Utc>>,
    /// When it last said the buyer is not subscribed.
    pub refused_at: Option<DateTime<Utc>>,
    /// What it said then.
    pub refusal: Option<String>,
    /// The latest problem reporting (a setup mistake or an outage), for the admin.
    pub last_problem: Option<String>,
    /// When it happened.
    pub last_problem_at: Option<DateTime<Utc>>,
    /// User-hours that could not be billed (too old, or refused), for the record.
    pub unbilled_user_hours: u64,
}

/// A stored state that is not one this version reads: never written over, as
/// what was bought would be lost with it.
pub const UNREADABLE_STATE: &str = "refusing to overwrite unreadable enterpriseMarketplaceBilling state: it is not a version 1 billing state of a known marketplace";

impl SelfHostedUsageState {
    /// A fresh state for `marketplace` (`createEmpty`).
    pub fn empty(marketplace: CloudMarketplaceKind) -> Self {
        Self {
            marketplace: Some(marketplace),
            ..Self::default()
        }
    }

    /// The state stored in the column (`fromJSON`): `Ok(None)` when nothing is
    /// stored, `Err` when what is stored is no version 1 state of a known
    /// marketplace. Every field is checked on the way, as Node checks it: this is
    /// what licenses the installation. The watched hour is read as earlier Rust
    /// builds wrote it too (`hourStart`, `users`).
    pub fn from_json(value: &Value) -> Result<Option<Self>, String> {
        if value.is_null() {
            return Ok(None);
        }
        let marketplace = value
            .as_object()
            .filter(|state| state.get("version").and_then(Value::as_f64) == Some(1.0))
            .and_then(|state| state.get("marketplace"))
            .and_then(Value::as_str)
            .and_then(CloudMarketplaceKind::from_db_str)
            .ok_or_else(|| UNREADABLE_STATE.to_string())?;
        let state = value.as_object().cloned().unwrap_or_default();
        let mut read = Self::empty(marketplace);
        read.observed_hour = state
            .get("observedHour")
            .and_then(Value::as_object)
            .and_then(|observed| {
                let start = iso_date(observed.get("start").or_else(|| observed.get("hourStart")))?;
                let max_users = count(observed.get("maxUsers").or_else(|| observed.get("users")));
                Some(ObservedHour { start, max_users })
            });
        read.pending_reports = state
            .get("pendingReports")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_object)
            .filter_map(read_pending_report)
            .collect();
        read.pending_reports.sort_by_key(|report| report.hour_start);
        read.carried_user_hours = count(state.get("carriedUserHours"));
        read.last_accepted_report = state
            .get("lastAcceptedReport")
            .and_then(Value::as_object)
            .and_then(|accepted| {
                Some(AcceptedUsageReport {
                    hour_start: iso_date(accepted.get("hourStart"))?,
                    accepted_at: iso_date(accepted.get("acceptedAt"))?,
                    report_id: text(accepted.get("reportId"))?,
                    quantity: count(accepted.get("quantity")),
                })
            });
        read.verified_at = iso_date(state.get("verifiedAt"));
        read.refused_at = iso_date(state.get("refusedAt"));
        read.refusal = text(state.get("refusal"));
        read.last_problem = text(state.get("lastProblem"));
        read.last_problem_at = iso_date(state.get("lastProblemAt"));
        read.unbilled_user_hours = count(state.get("unbilledUserHours"));
        Ok(Some(read))
    }

    /// The state as Node stores it (`toJSON`): dates as `toISOString` writes them.
    pub fn to_json(&self) -> Value {
        let date = |moment: Option<DateTime<Utc>>| moment.map(iso_millis);
        json!({
            "version": 1,
            "marketplace": self.marketplace.map(CloudMarketplaceKind::as_db_str),
            "observedHour": self.observed_hour.map(|hour| json!({
                "start": iso_millis(hour.start),
                "maxUsers": hour.max_users,
            })),
            "pendingReports": self.pending_reports.iter().map(|report| json!({
                "hourStart": iso_millis(report.hour_start),
                "quantity": report.quantity,
                "idempotencyKey": report.idempotency_key,
                "attempts": report.attempts,
                "firstAttemptAt": date(report.first_attempt_at),
                "lastError": report.last_error,
            })).collect::<Vec<_>>(),
            "carriedUserHours": self.carried_user_hours,
            "lastAcceptedReport": self.last_accepted_report.as_ref().map(|accepted| json!({
                "hourStart": iso_millis(accepted.hour_start),
                "quantity": accepted.quantity,
                "reportId": accepted.report_id,
                "acceptedAt": iso_millis(accepted.accepted_at),
            })),
            "verifiedAt": date(self.verified_at),
            "refusedAt": date(self.refused_at),
            "refusal": self.refusal,
            "lastProblem": self.last_problem,
            "lastProblemAt": date(self.last_problem_at),
            "unbilledUserHours": self.unbilled_user_hours,
        })
    }

    /// The user-hours still owed: the waiting reports and what rides in the next
    /// (`summarize(...).pendingUserHours`).
    pub fn pending_user_hours(&self) -> u64 {
        self.pending_reports
            .iter()
            .fold(self.carried_user_hours, |total, report| {
                total.saturating_add(report.quantity)
            })
    }

    /// Notes that the installation has `users` users at `now` (`observe`). When
    /// `now` is in a later hour than the one watched, the watched hour becomes a
    /// report (with any carried usage), and the new hour starts being watched.
    pub fn observe(&mut self, now: DateTime<Utc>, users: u64, instance_id: &str) {
        let hour_start = hour_start_of(now);
        let Some(watched) = self.observed_hour else {
            self.observed_hour = Some(ObservedHour {
                start: hour_start,
                max_users: users,
            });
            return;
        };
        // The same hour - or a clock that went back: keep watching it.
        if hour_start <= watched.start {
            self.observed_hour = Some(ObservedHour {
                start: watched.start,
                max_users: watched.max_users.max(users),
            });
            return;
        }
        // An hour an earlier Rust build reported as it went is not reported again.
        let already_reported = self
            .pending_reports
            .iter()
            .any(|report| report.hour_start == watched.start)
            || self
                .last_accepted_report
                .as_ref()
                .is_some_and(|accepted| accepted.hour_start == watched.start);
        if !already_reported {
            self.pending_reports.push(PendingUsageReport {
                hour_start: watched.start,
                quantity: watched.max_users.saturating_add(self.carried_user_hours),
                idempotency_key: idempotency_key_for(instance_id, watched.start),
                attempts: 0,
                first_attempt_at: None,
                last_error: None,
            });
            self.carried_user_hours = 0;
        }
        self.observed_hour = Some(ObservedHour {
            start: hour_start,
            max_users: users,
        });
    }

    /// The reports to send now, oldest first (`prepare`), after moving the ones
    /// the marketplace would think too old: never sent, they ride in the newest
    /// report not sent either (or the next one made); sent and never answered,
    /// they are dropped, as they may have been billed.
    pub fn prepare(&mut self, now: DateTime<Utc>, policy: ReportPolicy) -> PreparedReports {
        let mut prepared = PreparedReports::default();
        let mut carry = 0u64;
        let mut keep = Vec::new();
        for report in std::mem::take(&mut self.pending_reports) {
            let age = now - report.hour_start;
            if age > ChronoDuration::hours(MAX_BILLABLE_AGE_HOURS) {
                prepared.dropped_user_hours =
                    prepared.dropped_user_hours.saturating_add(report.quantity);
                prepared.notes.push(format!(
                    "{} user-hours from {} are more than 30 days old and were NOT billed.",
                    report.quantity,
                    iso_millis(report.hour_start)
                ));
                continue;
            }
            if age > policy.max_report_age {
                if report.attempts == 0 {
                    carry = carry.saturating_add(report.quantity);
                    continue;
                }
                prepared.dropped_user_hours =
                    prepared.dropped_user_hours.saturating_add(report.quantity);
                prepared.notes.push(format!(
                    "The report of {} user-hours for {} was sent {} time(s) without an answer and is now too old to send again; it may NOT have been billed.",
                    report.quantity,
                    iso_millis(report.hour_start),
                    report.attempts
                ));
                continue;
            }
            // Nothing to bill, and this marketplace refuses an empty report.
            if report.quantity == 0 && !policy.accepts_zero_quantity {
                continue;
            }
            keep.push(report);
        }
        self.pending_reports = keep;
        self.carry_into(carry);
        prepared.to_send = self.pending_reports.clone();
        prepared
    }

    /// Writes the attempt down before the report is sent (`claim`): from here on
    /// it may reach the marketplace, so it is never folded into another.
    pub fn claim(&mut self, idempotency_key: &str, now: DateTime<Utc>) {
        if let Some(report) = self
            .pending_reports
            .iter_mut()
            .find(|report| report.idempotency_key == idempotency_key)
        {
            report.attempts = report.attempts.saturating_add(1);
            report.first_attempt_at = report.first_attempt_at.or(Some(now));
        }
    }

    /// What the marketplace said about one report (`applyOutcome`).
    pub fn apply_outcome(
        &mut self,
        idempotency_key: &str,
        outcome: &SelfHostedUsageOutcome,
        now: DateTime<Utc>,
    ) {
        let Some(index) = self
            .pending_reports
            .iter()
            .position(|report| report.idempotency_key == idempotency_key)
        else {
            return;
        };
        let mut report = self.pending_reports.remove(index);
        match outcome {
            SelfHostedUsageOutcome::Accepted { report_id } => {
                self.last_accepted_report = Some(AcceptedUsageReport {
                    hour_start: report.hour_start,
                    quantity: report.quantity,
                    report_id: clip(report_id),
                    accepted_at: now,
                });
                self.verified_at = Some(now);
                self.last_problem = None;
                self.last_problem_at = None;
            }
            SelfHostedUsageOutcome::NotEntitled { detail } => {
                self.unbilled_user_hours = self.unbilled_user_hours.saturating_add(report.quantity);
                self.refused_at = Some(now);
                self.refusal = Some(clip(detail));
                self.note_problem(detail, now);
            }
            SelfHostedUsageOutcome::TooOld { detail } => {
                self.carry_into(report.quantity);
                self.note_problem(detail, now);
            }
            SelfHostedUsageOutcome::Conflict { detail } => {
                self.unbilled_user_hours = self.unbilled_user_hours.saturating_add(report.quantity);
                self.note_problem(detail, now);
            }
            // Sent again on the next run: it keeps its place, with what was said.
            SelfHostedUsageOutcome::Setup { detail } | SelfHostedUsageOutcome::Retry { detail } => {
                report.last_error = Some(clip(detail));
                self.pending_reports.insert(index, report);
                self.note_problem(detail, now);
            }
        }
    }

    fn note_problem(&mut self, detail: &str, now: DateTime<Utc>) {
        self.last_problem = Some(clip(detail));
        self.last_problem_at = Some(now);
    }

    /// Adds usage to the newest report that has never been sent, or keeps it for
    /// the next report made (`carryInto`).
    fn carry_into(&mut self, user_hours: u64) {
        if user_hours == 0 {
            return;
        }
        match self
            .pending_reports
            .iter_mut()
            .rev()
            .find(|report| report.attempts == 0)
        {
            Some(report) => report.quantity = report.quantity.saturating_add(user_hours),
            None => self.carried_user_hours = self.carried_user_hours.saturating_add(user_hours),
        }
    }
}

fn read_pending_report(entry: &Map<String, Value>) -> Option<PendingUsageReport> {
    Some(PendingUsageReport {
        hour_start: iso_date(entry.get("hourStart"))?,
        idempotency_key: text(entry.get("idempotencyKey"))?,
        quantity: count(entry.get("quantity")),
        attempts: count(entry.get("attempts")),
        first_attempt_at: iso_date(entry.get("firstAttemptAt")),
        last_error: text(entry.get("lastError")),
    })
}

/// A moment as JavaScript's `new Date(text)` reads the ISO 8601 forms Node writes
/// (`toIsoDateOrNull`); a time without an offset is UTC, the server's time zone.
fn iso_date(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let text = value?.as_str().filter(|text| !text.is_empty())?;
    DateTime::parse_from_rfc3339(text)
        .map(|moment| moment.with_timezone(&Utc))
        .ok()
        .or_else(|| {
            ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%dT%H:%M"]
                .iter()
                .find_map(|format| NaiveDateTime::parse_from_str(text, format).ok())
                .map(|naive| naive.and_utc())
        })
        .or_else(|| {
            NaiveDate::parse_from_str(text, "%Y-%m-%d")
                .ok()
                .and_then(|date| date.and_hms_opt(0, 0, 0))
                .map(|naive| naive.and_utc())
        })
}

/// A count (`toCount`): a positive finite number, rounded down; else 0.
fn count(value: Option<&Value>) -> u64 {
    match value.and_then(Value::as_f64) {
        // Positive and floored: the cast drops nothing floor() kept.
        Some(number) if number.is_finite() && number > 0.0 => number.floor() as u64,
        _ => 0,
    }
}

/// A non-empty string (`toTextOrNull`).
fn text(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

/// A message cut to 500 characters (`clip`).
fn clip(text: &str) -> String {
    if text.chars().count() > MAX_MESSAGE_LENGTH {
        let cut: String = text.chars().take(MAX_MESSAGE_LENGTH).collect();
        format!("{cut}...")
    } else {
        text.to_string()
    }
}

/// The start of the hour `moment` is in, UTC (`hourStartOf`).
pub fn hour_start_of(moment: DateTime<Utc>) -> DateTime<Utc> {
    moment
        .with_nanosecond(0)
        .and_then(|moment| moment.with_second(0))
        .and_then(|moment| moment.with_minute(0))
        .unwrap_or(moment)
}

/// A report's idempotency key (`idempotencyKeyFor`): the same for the same
/// installation and hour, so a retry from any pod is the same request (AWS's
/// `ClientToken`, Google's operation ID). A name-based UUID - Google recommends one,
/// and it fits AWS's 64 characters.
pub fn idempotency_key_for(instance_id: &str, hour_start: DateTime<Utc>) -> String {
    let hash = Sha256::digest(
        format!(
            "oneuptime-marketplace-usage:{instance_id}:{}",
            iso_millis(hour_start)
        )
        .as_bytes(),
    );
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&hash[..16]);
    // Version 5 and the RFC 4122 variant, so it reads as a name-based UUID.
    bytes[6] = (bytes[6] & 0x0f) | 0x50;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex = hex::encode(bytes);
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// What a marketplace takes (`ReportPolicy`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReportPolicy {
    /// How old a report may be and still be sent on its own.
    pub max_report_age: ChronoDuration,
    /// Whether a report of 0 may be sent.
    pub accepts_zero_quantity: bool,
}

/// What [`SelfHostedUsageState::prepare`] decided (`PreparedReports`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PreparedReports {
    /// The reports to send, oldest first.
    pub to_send: Vec<PendingUsageReport>,
    /// User-hours dropped: they may already have been billed, or are too old.
    pub dropped_user_hours: u64,
    /// Why, for the log.
    pub notes: Vec<String>,
}

/// One report as the marketplace is sent it (`SelfHostedUsageReport`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelfHostedUsageReport {
    /// The start of the hour the usage is for, on the hour.
    pub hour_start: DateTime<Utc>,
    /// User-hours.
    pub quantity: u64,
    /// The same for every attempt at this report.
    pub idempotency_key: String,
}

impl From<&PendingUsageReport> for SelfHostedUsageReport {
    fn from(report: &PendingUsageReport) -> Self {
        Self {
            hour_start: report.hour_start,
            quantity: report.quantity,
            idempotency_key: report.idempotency_key.clone(),
        }
    }
}

/// What a marketplace said about one report (`SelfHostedUsageOutcome`), so the run
/// never needs to know a marketplace's own error names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelfHostedUsageOutcome {
    /// Taken and billed: also the marketplace's word that the buyer is subscribed.
    Accepted {
        /// The marketplace's ID for it.
        report_id: String,
    },
    /// The buyer may not use, or can no longer be billed for, the product.
    NotEntitled {
        /// What the marketplace said.
        detail: String,
    },
    /// Older than the marketplace takes: its usage rides in a later report.
    TooOld {
        /// What the marketplace said.
        detail: String,
    },
    /// The marketplace already holds a different record for the hour: not billed.
    Conflict {
        /// What the marketplace said.
        detail: String,
    },
    /// The installation is set up wrong; an operator must fix it. Sent again.
    Setup {
        /// What is wrong.
        detail: String,
    },
    /// No answer about the report (an outage, throttling). Sent again.
    Retry {
        /// What happened.
        detail: String,
    },
}

impl SelfHostedUsageOutcome {
    /// Its name, as Node's `kind` spells it.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Accepted { .. } => "accepted",
            Self::NotEntitled { .. } => "not-entitled",
            Self::TooOld { .. } => "too-old",
            Self::Conflict { .. } => "conflict",
            Self::Setup { .. } => "setup",
            Self::Retry { .. } => "retry",
        }
    }
}

/// One way to bill the installation through the marketplace it was bought on
/// (`SelfHostedMarketplaceReporter`): AWS's `MeterUsage` from EKS, Microsoft's
/// custom meter from AKS, Google's Service Control from GKE.
#[async_trait]
pub trait SelfHostedUsageTransport: Send + Sync + fmt::Debug {
    /// The marketplace it reports to.
    fn marketplace(&self) -> CloudMarketplaceKind;
    /// How old a report may be and still be sent on its own, with room to spare
    /// (`maxReportAgeInMs`: AWS takes six hours, Microsoft 24).
    fn max_report_age(&self) -> ChronoDuration;
    /// Whether a report of 0 may be sent (`acceptsZeroQuantity`: Microsoft refuses them).
    fn accepts_zero_quantity(&self) -> bool;
    /// Sends one report.
    async fn report(&self, report: &SelfHostedUsageReport) -> SelfHostedUsageOutcome;
}

/// The stored billing (`StoredMarketplaceBilling`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredSelfHostedBilling {
    /// The state, `None` when nothing is stored yet.
    pub state: Option<SelfHostedUsageState>,
    /// The installation's ID, which every idempotency key is made from.
    pub instance_id: Option<String>,
}

/// Where the billing is kept (`MarketplaceBillingStore`): the `GlobalConfig` row.
#[async_trait]
pub trait SelfHostedUsageStore: Send + Sync + fmt::Debug {
    /// The stored billing; `None` while the `GlobalConfig` row does not exist yet.
    /// `Err` for a state that cannot be read, which is never written over.
    async fn load(&self) -> Result<Option<StoredSelfHostedBilling>, String>;
    /// Writes `state` over the stored one.
    async fn save(&self, state: &SelfHostedUsageState) -> Result<(), String>;
    /// Every user of the installation: a seat is a person existing here.
    async fn count_users(&self) -> Result<u64, String>;
}

/// One report a run sent, and what came of it (`MarketplaceUsageRunReport`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentSelfHostedReport {
    /// The hour it was for.
    pub hour_start: DateTime<Utc>,
    /// Its user-hours.
    pub quantity: u64,
    /// What the marketplace said ([`SelfHostedUsageOutcome::kind`]).
    pub outcome: &'static str,
}

/// How a run went (`MarketplaceUsageRunResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelfHostedUsageRunResult {
    /// Nothing was done, and why.
    Skipped(String),
    /// Usage was noted, and what was due was sent.
    Ran {
        /// The marketplace billed.
        marketplace: CloudMarketplaceKind,
        /// The users counted.
        users: u64,
        /// The reports sent, in order.
        reports: Vec<SentSelfHostedReport>,
        /// What keeps usage from being reported, when the settings are incomplete.
        problems: Vec<String>,
        /// Whether the marketplace confirmed or refused the subscription: the
        /// license is to be read again.
        license_changed: bool,
    },
}

impl SelfHostedUsageRunResult {
    /// How many reports were sent.
    pub fn reports_sent(&self) -> u64 {
        match self {
            Self::Ran { reports, .. } => reports.len() as u64,
            Self::Skipped(_) => 0,
        }
    }

    /// Whether the license should be read again.
    pub fn license_changed(&self) -> bool {
        matches!(
            self,
            Self::Ran {
                license_changed: true,
                ..
            }
        )
    }

    /// What the run did, in a line.
    pub fn summary(&self) -> String {
        match self {
            Self::Skipped(reason) => {
                format!("self-hosted marketplace usage not reported: {reason}")
            }
            Self::Ran {
                marketplace,
                users,
                reports,
                problems,
                ..
            } => {
                let sent = reports
                    .iter()
                    .map(|report| {
                        format!(
                            "{} user-hours for {} {}",
                            report.quantity,
                            iso_millis(report.hour_start),
                            report.outcome
                        )
                    })
                    .collect::<Vec<_>>();
                let mut line = format!(
                    "{}: {users} user(s) noted; {} report(s) sent",
                    marketplace.display_name(),
                    reports.len()
                );
                if !sent.is_empty() {
                    line.push_str(&format!(" ({})", sent.join(", ")));
                }
                if !problems.is_empty() {
                    line.push_str(&format!(
                        "; usage is kept but cannot be reported until this is fixed: {}",
                        problems.join(" ")
                    ));
                }
                line
            }
        }
    }
}

/// The reporter for configured settings (`getReporter`).
pub type SelfHostedReporterFor<'a> =
    dyn Fn(&SelfHostedMarketplaceConfig) -> Arc<dyn SelfHostedUsageTransport> + Send + Sync + 'a;

/// One run of `EnterpriseMarketplace:ReportUsage` (`MarketplaceUsageRun.run`).
///
/// 1. Only on a self-hosted installation (never OneUptime Cloud) that names a
///    marketplace (`ENTERPRISE_MARKETPLACE`).
/// 2. Under a lock, so two workers never send the same hour.
/// 3. Count the users and note them for this hour - even while the settings are
///    incomplete, so usage is kept until they are fixed.
/// 4. Send what is due, oldest first. Each attempt is written down before it is
///    sent, and each answer as soon as it comes, so a crash between the two can
///    never bill an hour twice.
/// 5. Say when the marketplace confirmed or refused the subscription, so the
///    caller reads the license again at once.
pub async fn run_self_hosted_usage_job(
    setup: &SelfHostedMarketplaceSetup,
    is_billing_enabled: bool,
    reporter_for: &SelfHostedReporterFor<'_>,
    lock: &dyn DistributedLock,
    store: &dyn SelfHostedUsageStore,
    now: DateTime<Utc>,
) -> Result<SelfHostedUsageRunResult, MarketplaceError> {
    if is_billing_enabled {
        return Ok(SelfHostedUsageRunResult::Skipped(
            "This is OneUptime Cloud: it sells through marketplaces, it is not billed through one."
                .to_string(),
        ));
    }
    let (marketplace, reporting) = match setup {
        SelfHostedMarketplaceSetup::None => {
            return Ok(SelfHostedUsageRunResult::Skipped(
                "This installation is not billed through a marketplace.".to_string(),
            ))
        }
        SelfHostedMarketplaceSetup::Incomplete {
            marketplace: None,
            problems,
        } => {
            let problems = problems.join(" ");
            tracing::warn!("{SELF_HOSTED_BILLING_LOG_PREFIX}: {problems}");
            return Ok(SelfHostedUsageRunResult::Skipped(problems));
        }
        SelfHostedMarketplaceSetup::Incomplete {
            marketplace: Some(marketplace),
            problems,
        } => (*marketplace, Err(problems.clone())),
        SelfHostedMarketplaceSetup::Configured(config) => {
            (config.marketplace(), Ok(reporter_for(config)))
        }
    };
    let asked = lock
        .acquire(SELF_HOSTED_USAGE_LOCK_KEY, SELF_HOSTED_USAGE_LOCK_TTL)
        .await;
    let lease = asked.map_err(|e| MarketplaceError::Transient(format!("lock error: {e}")))?;
    let Some(lease) = lease else {
        return Ok(SelfHostedUsageRunResult::Skipped(
            "Another run is reporting usage right now.".to_string(),
        ));
    };
    let result = run_locked(marketplace, reporting, store, now).await;
    if let Err(err) = lock.release(&lease).await {
        tracing::warn!("{SELF_HOSTED_BILLING_LOG_PREFIX}: the usage lock was not released: {err}");
    }
    result
}

async fn run_locked(
    marketplace: CloudMarketplaceKind,
    reporting: Result<Arc<dyn SelfHostedUsageTransport>, Vec<String>>,
    store: &dyn SelfHostedUsageStore,
    now: DateTime<Utc>,
) -> Result<SelfHostedUsageRunResult, MarketplaceError> {
    let name = marketplace.display_name();
    let Some(stored) = store.load().await.map_err(MarketplaceError::Transient)? else {
        return Ok(SelfHostedUsageRunResult::Skipped(
            "The GlobalConfig row does not exist yet.".to_string(),
        ));
    };
    let mut state = match stored.state {
        Some(state) if state.marketplace == Some(marketplace) => state,
        other => {
            if let Some(previous) = other {
                tracing::warn!(
                    "{SELF_HOSTED_BILLING_LOG_PREFIX}: this installation now bills through {name} instead of {}. {} user-hours still owed there were NOT billed.",
                    previous.marketplace.map_or("another marketplace", CloudMarketplaceKind::display_name),
                    previous.pending_user_hours()
                );
            }
            SelfHostedUsageState::empty(marketplace)
        }
    };
    let users = store
        .count_users()
        .await
        .map_err(MarketplaceError::Transient)?;
    let instance_id = stored
        .instance_id
        .unwrap_or_else(|| "oneuptime".to_string());
    state.observe(now, users, &instance_id);

    let transport = match reporting {
        Ok(transport) => transport,
        Err(problems) => {
            let words = problems.join(" ");
            state.last_problem = Some(words.clone());
            state.last_problem_at = Some(now);
            store
                .save(&state)
                .await
                .map_err(MarketplaceError::Transient)?;
            tracing::warn!("{SELF_HOSTED_BILLING_LOG_PREFIX}: usage is kept, but cannot be reported to {name} until this is fixed: {words}");
            return Ok(SelfHostedUsageRunResult::Ran {
                marketplace,
                users,
                reports: Vec::new(),
                problems,
                license_changed: false,
            });
        }
    };

    let prepared = state.prepare(
        now,
        ReportPolicy {
            max_report_age: transport.max_report_age(),
            accepts_zero_quantity: transport.accepts_zero_quantity(),
        },
    );
    state.unbilled_user_hours = state
        .unbilled_user_hours
        .saturating_add(prepared.dropped_user_hours);
    for note in &prepared.notes {
        tracing::error!("{SELF_HOSTED_BILLING_LOG_PREFIX} ({name}): {note}");
    }
    store
        .save(&state)
        .await
        .map_err(MarketplaceError::Transient)?;

    let verified_before = state.verified_at;
    let refused_before = state.refused_at;
    let mut reports = Vec::new();
    for planned in &prepared.to_send {
        // Read it back: an earlier report of this run may have carried usage into it.
        // Each report sent is a report `prepare` kept, which no outcome of another
        // takes away, and none is empty where the marketplace refuses an empty one.
        let current = state
            .pending_reports
            .iter()
            .find(|candidate| candidate.idempotency_key == planned.idempotency_key)
            .cloned()
            .unwrap_or(planned.clone());
        state.claim(&current.idempotency_key, now);
        store
            .save(&state)
            .await
            .map_err(MarketplaceError::Transient)?;
        let outcome = transport
            .report(&SelfHostedUsageReport::from(&current))
            .await;
        state.apply_outcome(&current.idempotency_key, &outcome, now);
        store
            .save(&state)
            .await
            .map_err(MarketplaceError::Transient)?;
        reports.push(SentSelfHostedReport {
            hour_start: current.hour_start,
            quantity: current.quantity,
            outcome: outcome.kind(),
        });
        log_outcome(name, &current, &outcome);
        // An outage, a setup problem or a refusal applies to the rest as well.
        if !matches!(
            outcome,
            SelfHostedUsageOutcome::Accepted { .. } | SelfHostedUsageOutcome::TooOld { .. }
        ) {
            break;
        }
    }
    Ok(SelfHostedUsageRunResult::Ran {
        marketplace,
        users,
        reports,
        problems: Vec::new(),
        license_changed: state.verified_at != verified_before || state.refused_at != refused_before,
    })
}

/// The log line of one outcome (`logOutcome`).
fn log_outcome(name: &str, report: &PendingUsageReport, outcome: &SelfHostedUsageOutcome) {
    let what = format!(
        "{} user-hours for {}",
        report.quantity,
        iso_millis(report.hour_start)
    );
    let prefix = SELF_HOSTED_BILLING_LOG_PREFIX;
    match outcome {
        SelfHostedUsageOutcome::Accepted { report_id } => {
            tracing::info!("{prefix}: {name} accepted {what} ({report_id}).");
        }
        SelfHostedUsageOutcome::NotEntitled { detail } => tracing::error!(
            "{prefix}: {name} says this installation is not subscribed to OneUptime Enterprise, so {what} were NOT billed: {detail}"
        ),
        SelfHostedUsageOutcome::Conflict { detail } => tracing::error!(
            "{prefix}: {name} already holds a different record for this hour, so {what} were NOT billed: {detail}"
        ),
        SelfHostedUsageOutcome::TooOld { detail } => tracing::warn!(
            "{prefix}: {name} found {what} too old; they ride in the next report: {detail}"
        ),
        SelfHostedUsageOutcome::Setup { detail } => tracing::error!(
            "{prefix}: {what} could not be reported to {name} because of how this installation is set up; it is tried again on the next run: {detail}"
        ),
        SelfHostedUsageOutcome::Retry { detail } => tracing::warn!(
            "{prefix}: {what} could not be reported to {name} right now; it is tried again on the next run: {detail}"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::marketplace::SelfHostedMarketplaceSetup;
    use ou_cache::{CacheError, LockLease};
    use parking_lot::Mutex;

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|moment| moment.with_timezone(&Utc))
            .unwrap_or_default()
    }

    const AWS_POLICY: ReportPolicy = ReportPolicy {
        max_report_age: ChronoDuration::hours(5),
        accepts_zero_quantity: true,
    };

    #[test]
    fn the_idempotency_key_is_nodes_name_based_uuid() {
        // Node: crypto sha256 of "oneuptime-marketplace-usage:<instance>:<hour ISO>",
        // its first 16 bytes made a version 5 UUID (checked against Node's own output).
        assert_eq!(
            idempotency_key_for(
                "f9c1d2e0-1111-4222-8333-444455556666",
                at("2026-12-10T09:00:00Z")
            ),
            "f3ba0002-c2f8-533b-988e-4586b1ce17da"
        );
        assert_eq!(
            idempotency_key_for("oneuptime", at("2026-12-10T09:00:00Z")),
            "6f4273d0-23f4-5089-b09b-642cd91855fd"
        );
        assert_eq!(
            hour_start_of(at("2026-12-10T09:59:59.999Z")),
            at("2026-12-10T09:00:00Z")
        );
    }

    #[test]
    fn an_hour_becomes_a_report_once_a_run_lands_in_a_later_one() {
        let mut state = SelfHostedUsageState::empty(CloudMarketplaceKind::Aws);
        state.observe(at("2026-12-10T09:05:00Z"), 4, "i");
        state.observe(at("2026-12-10T09:20:00Z"), 7, "i");
        // A clock that went back keeps watching the same hour.
        state.observe(at("2026-12-10T08:50:00Z"), 2, "i");
        assert_eq!(
            state.observed_hour,
            Some(ObservedHour {
                start: at("2026-12-10T09:00:00Z"),
                max_users: 7
            })
        );
        assert!(state.pending_reports.is_empty());
        state.carried_user_hours = 3;
        state.observe(at("2026-12-10T10:01:00Z"), 5, "i");
        assert_eq!(state.pending_reports.len(), 1);
        assert_eq!(state.pending_reports[0].quantity, 10);
        assert_eq!(state.pending_reports[0].attempts, 0);
        assert_eq!(state.carried_user_hours, 0);
        assert_eq!(
            state.observed_hour.map(|hour| (hour.start, hour.max_users)),
            Some((at("2026-12-10T10:00:00Z"), 5))
        );
        // The same hour is never reported twice, nor one already accepted.
        state.observed_hour = Some(ObservedHour {
            start: at("2026-12-10T09:00:00Z"),
            max_users: 1,
        });
        state.observe(at("2026-12-10T11:00:00Z"), 1, "i");
        assert_eq!(state.pending_reports.len(), 1);
        state.last_accepted_report = Some(AcceptedUsageReport {
            hour_start: at("2026-12-10T11:00:00Z"),
            quantity: 1,
            report_id: "r".to_string(),
            accepted_at: at("2026-12-10T11:30:00Z"),
        });
        state.observe(at("2026-12-10T12:00:00Z"), 1, "i");
        assert_eq!(state.pending_reports.len(), 1);
    }

    fn pending(hour: &str, quantity: u64, attempts: u64) -> PendingUsageReport {
        PendingUsageReport {
            hour_start: at(hour),
            quantity,
            idempotency_key: format!("key-{hour}"),
            attempts,
            first_attempt_at: None,
            last_error: None,
        }
    }

    #[test]
    fn reports_too_old_ride_in_the_next_or_are_counted_as_not_billed() {
        let now = at("2026-12-10T12:10:00Z");
        let mut state = SelfHostedUsageState::empty(CloudMarketplaceKind::Aws);
        state.pending_reports = vec![
            pending("2026-11-01T00:00:00Z", 9, 0),
            pending("2026-12-10T03:00:00Z", 4, 0),
            pending("2026-12-10T04:00:00Z", 6, 2),
            pending("2026-12-10T10:00:00Z", 0, 0),
            pending("2026-12-10T11:00:00Z", 5, 0),
        ];
        let prepared = state.prepare(now, AWS_POLICY);
        assert_eq!(prepared.dropped_user_hours, 15);
        assert_eq!(prepared.notes.len(), 2);
        assert!(prepared.notes[0].contains("more than 30 days old"));
        assert!(prepared.notes[1].contains("sent 2 time(s) without an answer"));
        // The never-sent too-old report rides in the newest report not sent yet.
        assert_eq!(
            prepared
                .to_send
                .iter()
                .map(|r| (r.hour_start, r.quantity))
                .collect::<Vec<_>>(),
            vec![
                (at("2026-12-10T10:00:00Z"), 0),
                (at("2026-12-10T11:00:00Z"), 9)
            ]
        );
        // Microsoft refuses an empty report: it is not kept.
        let mut azure = SelfHostedUsageState::empty(CloudMarketplaceKind::Azure);
        azure.pending_reports = vec![pending("2026-12-10T11:00:00Z", 0, 0)];
        let prepared = azure.prepare(
            now,
            ReportPolicy {
                max_report_age: ChronoDuration::hours(23),
                accepts_zero_quantity: false,
            },
        );
        assert!(prepared.to_send.is_empty());
        // With every report sent once, a too-old one waits for the next report made.
        let mut sent = SelfHostedUsageState::empty(CloudMarketplaceKind::Aws);
        sent.pending_reports = vec![
            pending("2026-12-10T03:00:00Z", 4, 0),
            pending("2026-12-10T11:00:00Z", 5, 1),
        ];
        sent.prepare(now, AWS_POLICY);
        assert_eq!(sent.carried_user_hours, 4);
    }

    #[test]
    fn every_outcome_is_written_down_as_node_writes_it() {
        let now = at("2026-12-10T12:10:00Z");
        let fresh = || {
            let mut state = SelfHostedUsageState::empty(CloudMarketplaceKind::Aws);
            state.pending_reports = vec![
                pending("2026-12-10T10:00:00Z", 3, 0),
                pending("2026-12-10T11:00:00Z", 5, 0),
            ];
            state
        };
        let key = "key-2026-12-10T10:00:00Z";

        let mut state = fresh();
        state.claim(key, now);
        state.claim("no-such-key", now);
        assert_eq!(state.pending_reports[0].attempts, 1);
        assert_eq!(state.pending_reports[0].first_attempt_at, Some(now));
        let long = "x".repeat(600);
        state.apply_outcome(
            key,
            &SelfHostedUsageOutcome::Accepted {
                report_id: long.clone(),
            },
            now,
        );
        assert_eq!(state.verified_at, Some(now));
        assert_eq!(
            state
                .last_accepted_report
                .as_ref()
                .map(|r| r.report_id.len()),
            Some(503)
        );
        assert_eq!(state.pending_reports.len(), 1);
        // An outcome for a report no longer waiting changes nothing.
        let before = state.clone();
        state.apply_outcome(
            key,
            &SelfHostedUsageOutcome::Retry {
                detail: "x".to_string(),
            },
            now,
        );
        assert_eq!(state, before);

        let mut state = fresh();
        state.apply_outcome(
            key,
            &SelfHostedUsageOutcome::NotEntitled {
                detail: "not subscribed".to_string(),
            },
            now,
        );
        assert_eq!(state.unbilled_user_hours, 3);
        assert_eq!(state.refused_at, Some(now));
        assert_eq!(state.refusal.as_deref(), Some("not subscribed"));

        let mut state = fresh();
        state.apply_outcome(
            key,
            &SelfHostedUsageOutcome::TooOld {
                detail: "old".to_string(),
            },
            now,
        );
        assert_eq!(state.pending_reports[0].quantity, 8);
        assert_eq!(state.last_problem.as_deref(), Some("old"));

        let mut state = fresh();
        state.apply_outcome(
            key,
            &SelfHostedUsageOutcome::Conflict {
                detail: "dup".to_string(),
            },
            now,
        );
        assert_eq!(state.unbilled_user_hours, 3);
        assert_eq!(state.pending_reports.len(), 1);

        for outcome in [
            SelfHostedUsageOutcome::Setup {
                detail: "fix it".to_string(),
            },
            SelfHostedUsageOutcome::Retry {
                detail: "fix it".to_string(),
            },
        ] {
            let mut state = fresh();
            state.apply_outcome(key, &outcome, now);
            assert_eq!(state.pending_reports.len(), 2);
            assert_eq!(
                state.pending_reports[0].last_error.as_deref(),
                Some("fix it")
            );
            assert_eq!(state.last_problem_at, Some(now));
        }
        assert_eq!(
            [
                SelfHostedUsageOutcome::NotEntitled {
                    detail: String::new()
                }
                .kind(),
                SelfHostedUsageOutcome::TooOld {
                    detail: String::new()
                }
                .kind(),
                SelfHostedUsageOutcome::Conflict {
                    detail: String::new()
                }
                .kind(),
                SelfHostedUsageOutcome::Setup {
                    detail: String::new()
                }
                .kind(),
            ],
            ["not-entitled", "too-old", "conflict", "setup"]
        );
    }

    #[test]
    fn the_state_reads_and_writes_as_node_stores_it() {
        let node = json!({
            "version": 1,
            "marketplace": "GoogleCloud",
            "observedHour": { "start": "2026-12-10T10:00:00.000Z", "maxUsers": 14.7 },
            "pendingReports": [
                { "hourStart": "2026-12-10T09:00:00.000Z", "quantity": 12, "idempotencyKey": "k-2",
                  "attempts": 1, "firstAttemptAt": "2026-12-10T09:05:00.000Z", "lastError": "busy" },
                { "hourStart": "2026-12-10T08:00:00", "quantity": -3, "idempotencyKey": "k-1", "attempts": 0 },
                { "hourStart": "not a date", "idempotencyKey": "k-x" },
                { "hourStart": "2026-12-10", "idempotencyKey": "" },
                "not an object",
            ],
            "carriedUserHours": 3,
            "lastAcceptedReport": { "hourStart": "2026-12-10T07:00:00.000Z", "quantity": 9,
                                    "reportId": "op-7", "acceptedAt": "2026-12-10T07:10:00.000Z" },
            "verifiedAt": "2026-12-10T07:10:00.000Z",
            "refusedAt": null,
            "refusal": "",
            "lastProblem": "busy",
            "lastProblemAt": "2026-12-10T09:05:00.000Z",
            "unbilledUserHours": 2,
        });
        let state = SelfHostedUsageState::from_json(&node)
            .ok()
            .flatten()
            .unwrap_or_default();
        assert_eq!(state.marketplace, Some(CloudMarketplaceKind::GoogleCloud));
        assert_eq!(state.observed_hour.map(|h| h.max_users), Some(14));
        assert_eq!(
            state
                .pending_reports
                .iter()
                .map(|r| (r.idempotency_key.as_str(), r.quantity))
                .collect::<Vec<_>>(),
            vec![("k-1", 0), ("k-2", 12)]
        );
        assert_eq!(state.pending_user_hours(), 15);
        assert_eq!(state.refusal, None);
        assert_eq!(state.unbilled_user_hours, 2);
        let written = state.to_json();
        assert_eq!(written["observedHour"]["start"], "2026-12-10T10:00:00.000Z");
        assert_eq!(written["pendingReports"][1]["lastError"], "busy");
        assert_eq!(written["pendingReports"][0]["firstAttemptAt"], Value::Null);
        assert_eq!(written["lastAcceptedReport"]["reportId"], "op-7");
        assert_eq!(
            SelfHostedUsageState::from_json(&written).ok().flatten(),
            Some(state)
        );
        // What licenses the installation reads what is written.
        let summary = ou_app::licensing::EnterpriseMarketplaceBillingState::from_json(&written)
            .map(|read| read.summarize());
        assert_eq!(
            summary
                .as_ref()
                .and_then(|s| s.get("pendingUserHours").cloned()),
            Some(json!(15))
        );

        // As an earlier Rust build wrote it: the watched hour as hourStart and users.
        let earlier = json!({
            "version": 1, "marketplace": "Azure",
            "observedHour": { "hourStart": "2026-12-10T10:00:00Z", "users": 6 },
            "claimedHour": "2026-12-10T10:00:00Z", "observedUsers": 6,
        });
        let read = SelfHostedUsageState::from_json(&earlier).ok().flatten();
        assert_eq!(
            read.and_then(|s| s.observed_hour),
            Some(ObservedHour {
                start: at("2026-12-10T10:00:00Z"),
                max_users: 6
            })
        );
        assert_eq!(SelfHostedUsageState::from_json(&Value::Null), Ok(None));
        for unreadable in [
            json!("text"),
            json!({ "version": 2, "marketplace": "AWS" }),
            json!({ "version": 1, "marketplace": "aws" }),
            json!({ "version": 1 }),
        ] {
            assert_eq!(
                SelfHostedUsageState::from_json(&unreadable),
                Err(UNREADABLE_STATE.to_string()),
                "{unreadable}"
            );
        }
    }

    #[derive(Debug, Default)]
    struct MemoryStore {
        stored: Mutex<Option<StoredSelfHostedBilling>>,
        saves: Mutex<Vec<SelfHostedUsageState>>,
        fail_save: bool,
    }

    #[async_trait]
    impl SelfHostedUsageStore for MemoryStore {
        async fn load(&self) -> Result<Option<StoredSelfHostedBilling>, String> {
            Ok(self.stored.lock().clone())
        }
        async fn save(&self, state: &SelfHostedUsageState) -> Result<(), String> {
            if self.fail_save {
                return Err("the database is down".to_string());
            }
            self.saves.lock().push(state.clone());
            Ok(())
        }
        async fn count_users(&self) -> Result<u64, String> {
            Ok(2)
        }
    }

    #[derive(Debug)]
    struct Lock {
        free: bool,
        release_fails: bool,
    }

    #[async_trait]
    impl DistributedLock for Lock {
        async fn acquire(
            &self,
            key: &str,
            _ttl: std::time::Duration,
        ) -> Result<Option<LockLease>, CacheError> {
            Ok(self.free.then(|| LockLease {
                key: key.to_string(),
                token: "t".to_string(),
            }))
        }
        async fn release(&self, _lease: &LockLease) -> Result<bool, CacheError> {
            if self.release_fails {
                return Err(CacheError::Backend("gone".to_string()));
            }
            Ok(true)
        }
    }

    #[derive(Debug)]
    struct Scripted(Mutex<Vec<SelfHostedUsageOutcome>>);

    #[async_trait]
    impl SelfHostedUsageTransport for Scripted {
        fn marketplace(&self) -> CloudMarketplaceKind {
            CloudMarketplaceKind::Azure
        }
        fn max_report_age(&self) -> ChronoDuration {
            ChronoDuration::hours(23)
        }
        fn accepts_zero_quantity(&self) -> bool {
            false
        }
        async fn report(&self, _report: &SelfHostedUsageReport) -> SelfHostedUsageOutcome {
            self.0.lock().remove(0)
        }
    }

    fn azure_config() -> SelfHostedMarketplaceConfig {
        SelfHostedMarketplaceConfig::Azure {
            resource_id: "/subscriptions/s/app".to_string(),
            plan_id: "enterprise".to_string(),
            client_id: "c".to_string(),
        }
    }

    #[tokio::test]
    async fn a_run_sends_what_is_due_oldest_first_and_stops_at_a_refusal() -> Result<(), String> {
        ou_testkit::trace_everything();
        let now = Utc::now();
        let hour = hour_start_of(now);
        let mut state = SelfHostedUsageState::empty(CloudMarketplaceKind::Azure);
        state.pending_reports = vec![
            PendingUsageReport {
                hour_start: hour - ChronoDuration::hours(3),
                ..pending("2026-12-10T00:00:00Z", 2, 0)
            },
            PendingUsageReport {
                hour_start: hour - ChronoDuration::hours(2),
                idempotency_key: "zero".to_string(),
                ..pending("2026-12-10T00:00:00Z", 0, 1)
            },
        ];
        state.observed_hour = Some(ObservedHour {
            start: hour - ChronoDuration::hours(1),
            max_users: 4,
        });
        let store = MemoryStore {
            stored: Mutex::new(Some(StoredSelfHostedBilling {
                state: Some(state),
                instance_id: Some("inst".to_string()),
            })),
            ..MemoryStore::default()
        };
        // Too old, then a refusal: the first rides in the next report, the second
        // stops the run.
        let transport: Arc<dyn SelfHostedUsageTransport> = Arc::new(Scripted(Mutex::new(vec![
            SelfHostedUsageOutcome::TooOld {
                detail: "Expired".to_string(),
            },
            SelfHostedUsageOutcome::NotEntitled {
                detail: "ResourceNotActive".to_string(),
            },
        ])));
        let reporter = |_: &SelfHostedMarketplaceConfig| Arc::clone(&transport);
        let lock = Lock {
            free: true,
            release_fails: true,
        };
        let result = run_self_hosted_usage_job(
            &SelfHostedMarketplaceSetup::Configured(azure_config()),
            false,
            &reporter,
            &lock,
            &store,
            now,
        )
        .await;
        assert_eq!(
            result,
            Ok(SelfHostedUsageRunResult::Ran {
                marketplace: CloudMarketplaceKind::Azure,
                users: 2,
                reports: vec![
                    SentSelfHostedReport {
                        hour_start: hour - ChronoDuration::hours(3),
                        quantity: 2,
                        outcome: "too-old"
                    },
                    SentSelfHostedReport {
                        hour_start: hour - ChronoDuration::hours(1),
                        quantity: 6,
                        outcome: "not-entitled"
                    },
                ],
                problems: Vec::new(),
                license_changed: true,
            })
        );
        assert_eq!(transport.marketplace(), CloudMarketplaceKind::Azure);
        let saved = store.saves.lock().last().cloned().unwrap_or_default();
        assert!(saved.refused_at.is_some());
        assert_eq!(saved.unbilled_user_hours, 6);
        assert!(result
            .as_ref()
            .map(SelfHostedUsageRunResult::summary)
            .unwrap_or_default()
            .contains("2 user-hours for"));

        // A save that fails fails the run.
        let failing = MemoryStore {
            stored: Mutex::new(Some(StoredSelfHostedBilling {
                state: None,
                instance_id: None,
            })),
            fail_save: true,
            ..MemoryStore::default()
        };
        for setup in [
            SelfHostedMarketplaceSetup::Configured(azure_config()),
            SelfHostedMarketplaceSetup::Incomplete {
                marketplace: Some(CloudMarketplaceKind::Azure),
                problems: vec!["missing".to_string()],
            },
        ] {
            assert!(run_self_hosted_usage_job(
                &setup,
                false,
                &reporter,
                &Lock {
                    free: true,
                    release_fails: false
                },
                &failing,
                now
            )
            .await
            .is_err());
        }

        // Usage more than 30 days old is dropped and said so; a conflict is not billed.
        let mut old = SelfHostedUsageState::empty(CloudMarketplaceKind::Azure);
        old.pending_reports = vec![
            PendingUsageReport {
                hour_start: hour - ChronoDuration::days(31),
                ..pending("2026-12-10T00:00:00Z", 7, 0)
            },
            PendingUsageReport {
                hour_start: hour - ChronoDuration::hours(1),
                idempotency_key: "recent".to_string(),
                ..pending("2026-12-10T00:00:00Z", 3, 0)
            },
        ];
        old.observed_hour = Some(ObservedHour {
            start: hour,
            max_users: 1,
        });
        let store = MemoryStore {
            stored: Mutex::new(Some(StoredSelfHostedBilling {
                state: Some(old),
                instance_id: None,
            })),
            ..MemoryStore::default()
        };
        let conflict: Arc<dyn SelfHostedUsageTransport> = Arc::new(Scripted(Mutex::new(vec![
            SelfHostedUsageOutcome::Conflict {
                detail: "Duplicate".to_string(),
            },
        ])));
        let reporter = |_: &SelfHostedMarketplaceConfig| Arc::clone(&conflict);
        let result = run_self_hosted_usage_job(
            &SelfHostedMarketplaceSetup::Configured(azure_config()),
            false,
            &reporter,
            &Lock {
                free: true,
                release_fails: false,
            },
            &store,
            now,
        )
        .await;
        assert_eq!(
            result.as_ref().map(SelfHostedUsageRunResult::reports_sent),
            Ok(1)
        );
        let saved = store.saves.lock().last().cloned().unwrap_or_default();
        assert_eq!(saved.unbilled_user_hours, 10);
        assert!(saved.pending_reports.is_empty());
        Ok(())
    }

    /// Every installation reports through `transport`.
    fn through(
        transport: &Arc<dyn SelfHostedUsageTransport>,
    ) -> impl Fn(&SelfHostedMarketplaceConfig) -> Arc<dyn SelfHostedUsageTransport> + '_ {
        move |_| Arc::clone(transport)
    }

    #[tokio::test]
    async fn a_run_goes_on_after_an_accepted_report_and_stops_at_an_outage() {
        ou_testkit::trace_everything();
        let now = Utc::now();
        let hour = hour_start_of(now);
        let owed = |hours_ago: i64, users: u64| PendingUsageReport {
            hour_start: hour - ChronoDuration::hours(hours_ago),
            idempotency_key: format!("{hours_ago} hours ago"),
            ..pending("2026-12-10T00:00:00Z", users, 0)
        };
        for (stopped_by, outcome) in [
            (
                SelfHostedUsageOutcome::Retry {
                    detail: "HTTP 503".to_string(),
                },
                "retry",
            ),
            (
                SelfHostedUsageOutcome::Setup {
                    detail: "Not yet published".to_string(),
                },
                "setup",
            ),
        ] {
            let mut state = SelfHostedUsageState::empty(CloudMarketplaceKind::Azure);
            state.pending_reports = vec![owed(3, 2), owed(2, 3), owed(1, 4)];
            let store = MemoryStore {
                stored: Mutex::new(Some(StoredSelfHostedBilling {
                    state: Some(state),
                    instance_id: Some("inst".to_string()),
                })),
                ..MemoryStore::default()
            };
            let transport: Arc<dyn SelfHostedUsageTransport> =
                Arc::new(Scripted(Mutex::new(vec![
                    SelfHostedUsageOutcome::Accepted {
                        report_id: "r-1".to_string(),
                    },
                    stopped_by,
                ])));
            let result = run_self_hosted_usage_job(
                &SelfHostedMarketplaceSetup::Configured(azure_config()),
                false,
                &through(&transport),
                &Lock {
                    free: true,
                    release_fails: false,
                },
                &store,
                now,
            )
            .await;
            assert_eq!(
                result,
                Ok(SelfHostedUsageRunResult::Ran {
                    marketplace: CloudMarketplaceKind::Azure,
                    users: 2,
                    reports: vec![
                        SentSelfHostedReport {
                            hour_start: hour - ChronoDuration::hours(3),
                            quantity: 2,
                            outcome: "accepted"
                        },
                        SentSelfHostedReport {
                            hour_start: hour - ChronoDuration::hours(2),
                            quantity: 3,
                            outcome
                        },
                    ],
                    problems: Vec::new(),
                    license_changed: true,
                })
            );
            // What was not accepted is still owed.
            let saved = store.saves.lock().last().cloned().unwrap_or_default();
            assert_eq!(saved.pending_user_hours(), 7);
        }
    }

    #[tokio::test]
    async fn usage_is_kept_for_a_marketplace_that_cannot_be_asked_yet() {
        ou_testkit::trace_everything();
        // It was billed through AWS before.
        let mut before = SelfHostedUsageState::empty(CloudMarketplaceKind::Aws);
        before.pending_reports = vec![pending("2026-12-10T00:00:00Z", 5, 0)];
        let store = MemoryStore {
            stored: Mutex::new(Some(StoredSelfHostedBilling {
                state: Some(before),
                instance_id: None,
            })),
            ..MemoryStore::default()
        };
        let transport: Arc<dyn SelfHostedUsageTransport> =
            Arc::new(Scripted(Mutex::new(Vec::new())));
        let now = Utc::now();
        let result = run_self_hosted_usage_job(
            &SelfHostedMarketplaceSetup::Incomplete {
                marketplace: Some(CloudMarketplaceKind::Azure),
                problems: vec!["The plan is missing.".to_string()],
            },
            false,
            &through(&transport),
            &Lock {
                free: true,
                release_fails: false,
            },
            &store,
            now,
        )
        .await;
        assert_eq!(
            result,
            Ok(SelfHostedUsageRunResult::Ran {
                marketplace: CloudMarketplaceKind::Azure,
                users: 2,
                reports: Vec::new(),
                problems: vec!["The plan is missing.".to_string()],
                license_changed: false,
            })
        );
        let saved = store.saves.lock().last().cloned().unwrap_or_default();
        assert_eq!(saved.marketplace, Some(CloudMarketplaceKind::Azure));
        assert_eq!(saved.last_problem.as_deref(), Some("The plan is missing."));
        assert_eq!(
            saved.observed_hour,
            Some(ObservedHour {
                start: hour_start_of(now),
                max_users: 2
            })
        );
    }

    #[tokio::test]
    async fn a_run_is_skipped_where_nothing_is_billed_through_a_marketplace() {
        ou_testkit::trace_everything();
        let store = MemoryStore::default();
        let transport: Arc<dyn SelfHostedUsageTransport> =
            Arc::new(Scripted(Mutex::new(Vec::new())));
        let reporter = |_: &SelfHostedMarketplaceConfig| Arc::clone(&transport);
        let free = Lock {
            free: true,
            release_fails: false,
        };
        let configured = SelfHostedMarketplaceSetup::Configured(azure_config());
        for (setup, billing, lock, words) in [
            (&configured, true, &free, "OneUptime Cloud"),
            (
                &SelfHostedMarketplaceSetup::None,
                false,
                &free,
                "not billed through a marketplace",
            ),
            (
                &SelfHostedMarketplaceSetup::Incomplete {
                    marketplace: None,
                    problems: vec!["ENTERPRISE_MARKETPLACE is \"oracle\"".to_string()],
                },
                false,
                &free,
                "oracle",
            ),
            (
                &configured,
                false,
                &Lock {
                    free: false,
                    release_fails: false,
                },
                "Another run",
            ),
            (&configured, false, &free, "GlobalConfig row does not exist"),
        ] {
            let result =
                run_self_hosted_usage_job(setup, billing, &reporter, lock, &store, Utc::now())
                    .await;
            let summary = result.as_ref().map(SelfHostedUsageRunResult::summary);
            assert!(
                summary.as_deref().is_ok_and(|line| line.contains(words)),
                "{summary:?}"
            );
            assert_eq!(
                result.as_ref().map(SelfHostedUsageRunResult::reports_sent),
                Ok(0)
            );
            assert_eq!(
                result
                    .as_ref()
                    .map(SelfHostedUsageRunResult::license_changed),
                Ok(false)
            );
        }
        assert!(store.saves.lock().is_empty());
    }
}
