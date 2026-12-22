//! `Cloud:EvaluateCloudCommitments`, as Node's `CloudCommitmentAlertEvaluator` runs it: for
//! each project with commitments or cloud cost settings, each reserved instance, savings plan
//! or committed use discount alerts as its end nears - at each of the project's days before it
//! (90, 30 and 7 by default), the nearest one passed - unless it renews itself or a renewal is
//! queued; and when it was used less than the project's threshold over its last week. Each
//! account's coverage alerts when it drops below the project's threshold. An alert whose
//! reason is gone is resolved, saying why.
//!
//! The commitments' state is written as the clouds write it, in lower case (`active`).

use super::alerts::{create_alert, open_alert, resolve_alert, severity_id, NewAlert};
use super::evaluator::account_scope;
use super::words::{format_alert_day, format_amount, to_day};
use super::ISSUE;
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::{find_table, CreateBy, DbError, InteractionProps};
use ou_model_hooks::js;
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::rotation::{order_for_rotation, read_cursor, RotationRun};
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use uuid::Uuid;

/// The job's name in the catalog.
pub const EVALUATE_COMMITMENTS_JOB: &str = "Cloud:EvaluateCloudCommitments";

/// The days before a commitment ends it alerts at, by default.
pub const DEFAULT_EXPIRY_DAYS: [f64; 3] = [90.0, 30.0, 7.0];
/// The use below which a commitment alerts, by default.
pub const DEFAULT_UTILIZATION_THRESHOLD: f64 = 80.0;
/// The coverage below which an account alerts, by default.
pub const DEFAULT_COVERAGE_THRESHOLD: f64 = 60.0;
/// The days a commitment's use is judged over.
pub const UNDER_USE_DAYS: i64 = 7;
/// The most days before an end a project may alert at.
pub const EXPIRY_DAYS_MAX: f64 = 1095.0;
/// The days of a month, as the plans count them (`CLOUD_PLAN_DAYS_PER_MONTH`).
pub const PLAN_DAYS_PER_MONTH: f64 = 365.25 / 12.0;

/// At most this many rows of a kind are read (`LIMIT_MAX`).
const ROWS_AT_MOST: i64 = 10_000;

/// A commitment's state, as its cloud says it (`CloudCommitmentState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommitmentState {
    /// In force.
    Active,
    /// Bought, starting later.
    Queued,
    /// Being bought.
    Pending,
    /// Over.
    Expired,
    /// Given back.
    Retired,
}

impl CommitmentState {
    /// A state as stored; an unknown one is read as active (`isCloudCommitmentState`).
    pub fn read(value: Option<&str>) -> Self {
        match value {
            Some("queued") => Self::Queued,
            Some("pending") => Self::Pending,
            Some("expired") => Self::Expired,
            Some("retired") => Self::Retired,
            _ => Self::Active,
        }
    }

    /// As stored in `CloudCommitment.state`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Queued => "queued",
            Self::Pending => "pending",
            Self::Expired => "expired",
            Self::Retired => "retired",
        }
    }
}

/// `splitExpiryDays`: the entries of a list of days, by any comma or space.
fn split_expiry_days(text: &str) -> Vec<&str> {
    text.split(|c: char| c.is_whitespace() || [',', ';', '،', '、', '，', '؛'].contains(&c))
        .map(js::trim)
        .filter(|entry| !entry.is_empty())
        .collect()
}

/// `readExpiryDay`: whole days from 1 to [`EXPIRY_DAYS_MAX`].
fn read_expiry_day(entry: &str) -> Option<f64> {
    let text = js::trim(entry);
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let days = js::string_to_number(text);
    (1.0..=EXPIRY_DAYS_MAX).contains(&days).then_some(days)
}

/// `readCloudCommitmentExpiryDays`: the days before an end to alert at, each once, the
/// furthest first; the defaults when none reads.
pub fn read_expiry_days(value: Option<&str>) -> Vec<f64> {
    let mut days: Vec<f64> = Vec::new();
    for day in split_expiry_days(value.unwrap_or_default())
        .into_iter()
        .filter_map(read_expiry_day)
    {
        if !days.contains(&day) {
            days.push(day);
        }
    }
    days.sort_by(|a, b| b.total_cmp(a));
    if days.is_empty() {
        DEFAULT_EXPIRY_DAYS.to_vec()
    } else {
        days
    }
}

/// `readCloudCommitmentPercentThreshold`: a percent above 0 and at most 100, or `fallback`.
pub fn read_percent_threshold(value: Option<f64>, fallback: Option<f64>) -> Option<f64> {
    match value {
        None => fallback,
        Some(percent) if percent.is_finite() && percent > 0.0 && percent <= 100.0 => Some(percent),
        Some(_) => fallback,
    }
}

/// What a commitment remembers of its alerts (`CloudCommitmentAlertState`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CommitmentAlertState {
    /// The days before its end it alerted at.
    pub expiry_thresholds: Vec<f64>,
    /// Its open alert of its end.
    pub expiry_alert_id: Option<String>,
    /// Its open alert of its use.
    pub under_use_alert_id: Option<String>,
}

fn read_alert_id(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map(str::to_string)
}

impl CommitmentAlertState {
    /// `readCloudCommitmentAlertState`.
    pub fn read(value: Option<&Value>) -> Self {
        let Some(record) = value.and_then(Value::as_object) else {
            return Self::default();
        };
        Self {
            expiry_thresholds: record
                .get("expiryThresholds")
                .and_then(Value::as_array)
                .map(|entries| {
                    entries
                        .iter()
                        .map(js::to_number)
                        .filter(|entry| entry.is_finite() && *entry > 0.0)
                        .collect()
                })
                .unwrap_or_default(),
            expiry_alert_id: read_alert_id(record.get("expiryAlertId")),
            under_use_alert_id: read_alert_id(record.get("underUseAlertId")),
        }
    }

    /// The state as Node writes it: an id that is not there, left out.
    pub fn to_json(&self) -> Value {
        let mut record = Map::new();
        record.insert(
            "expiryThresholds".to_string(),
            Value::Array(
                self.expiry_thresholds
                    .iter()
                    .map(|threshold| js::number_value(*threshold))
                    .collect(),
            ),
        );
        if let Some(id) = &self.expiry_alert_id {
            record.insert("expiryAlertId".to_string(), json!(id));
        }
        if let Some(id) = &self.under_use_alert_id {
            record.insert("underUseAlertId".to_string(), json!(id));
        }
        Value::Object(record)
    }
}

/// Why an alert is resolved (`CloudCommitmentResolution`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolution {
    /// A nearer alert of its end took over.
    Superseded,
    /// It ended.
    Ended,
    /// It renews.
    Renewed,
    /// Its cloud no longer lists it.
    Gone,
    /// It is back at or above the threshold.
    Recovered,
    /// Commitment alerts were turned off.
    TurnedOff,
}

impl Resolution {
    /// `CLOUD_COMMITMENT_RESOLUTION_WORDS`.
    pub const fn words(self) -> &'static str {
        match self {
            Self::Superseded => "Resolved by OneUptime: a nearer alert for this commitment's end took over.",
            Self::Ended => "Resolved by OneUptime: the commitment has ended, or there is nothing left for it to cover.",
            Self::Renewed => "Resolved by OneUptime: the commitment renews itself, or a renewal starts when it ends.",
            Self::Gone => "Resolved by OneUptime: the cloud no longer lists the commitment.",
            Self::Recovered => "Resolved by OneUptime: it is back at or above the threshold.",
            Self::TurnedOff => "Resolved by OneUptime: commitment alerts were turned off.",
        }
    }
}

/// What a commitment's alerts are decided from (`CloudCommitmentAlertFacts`).
#[derive(Debug, Clone, PartialEq)]
pub struct CommitmentFacts {
    /// Its state.
    pub state: CommitmentState,
    /// When it started.
    pub starts_at: Option<DateTime<Utc>>,
    /// When it ends.
    pub ends_at: Option<DateTime<Utc>>,
    /// Whether it renews itself.
    pub is_auto_renew: bool,
    /// Whether a renewal is queued to start when it ends.
    pub has_queued_renewal: bool,
    /// How much of it was used over its last week.
    pub week_utilization_percent: Option<f64>,
    /// Whether its cloud still lists it.
    pub is_listed: bool,
}

/// A project's settings of commitment alerts (`CloudCommitmentAlertSettings`).
#[derive(Debug, Clone, PartialEq)]
pub struct CommitmentSettings {
    /// Whether they alert at all.
    pub is_enabled: bool,
    /// The days before an end to alert at.
    pub expiry_days: Vec<f64>,
    /// The use below which a commitment alerts; none for never.
    pub utilization_threshold: Option<f64>,
}

/// What a commitment's check decides (`CloudCommitmentAlertDecision`).
#[derive(Debug, Clone, PartialEq)]
pub struct CommitmentDecision {
    /// Its end's alert to raise: the days before its end passed, and the days left.
    pub raise_expiry: Option<(f64, i64)>,
    /// Its use's alert to raise: how much was used.
    pub raise_under_use: Option<f64>,
    /// The alerts to resolve, each with why.
    pub resolve: Vec<(String, Resolution)>,
    /// What it remembers from now on.
    pub state: CommitmentAlertState,
}

/// `getCloudCommitmentDaysLeft`: the whole days to its end.
pub fn days_left(ends_at: DateTime<Utc>, now: DateTime<Utc>) -> i64 {
    (ends_at - now)
        .num_milliseconds()
        .div_euclid(24 * 60 * 60 * 1000)
}

/// `decideCloudCommitmentAlerts`.
pub fn decide_commitment(
    facts: &CommitmentFacts,
    previous: &CommitmentAlertState,
    settings: &CommitmentSettings,
    now: DateTime<Utc>,
) -> CommitmentDecision {
    let mut decision = CommitmentDecision {
        raise_expiry: None,
        raise_under_use: None,
        resolve: Vec::new(),
        state: previous.clone(),
    };
    let resolve_expiry = |decision: &mut CommitmentDecision, reason: Resolution| {
        if let Some(id) = decision.state.expiry_alert_id.take() {
            decision.resolve.push((id, reason));
        }
    };
    let resolve_under_use = |decision: &mut CommitmentDecision, reason: Resolution| {
        if let Some(id) = decision.state.under_use_alert_id.take() {
            decision.resolve.push((id, reason));
        }
    };
    let has_ended = matches!(
        facts.state,
        CommitmentState::Expired | CommitmentState::Retired
    ) || facts.ends_at.is_some_and(|ends_at| ends_at <= now);
    if !facts.is_listed || has_ended {
        let reason = if facts.is_listed {
            Resolution::Ended
        } else {
            Resolution::Gone
        };
        resolve_expiry(&mut decision, reason);
        resolve_under_use(&mut decision, reason);
        return decision;
    }
    if !settings.is_enabled {
        resolve_expiry(&mut decision, Resolution::TurnedOff);
        resolve_under_use(&mut decision, Resolution::TurnedOff);
        return decision;
    }
    if facts.state != CommitmentState::Active {
        return decision;
    }
    if facts.is_auto_renew || facts.has_queued_renewal {
        resolve_expiry(&mut decision, Resolution::Renewed);
    } else if let Some(ends_at) = facts.ends_at {
        let days_left = days_left(ends_at, now);
        let left = days_left as f64;
        let mut passed: Vec<f64> = settings
            .expiry_days
            .iter()
            .copied()
            .filter(|threshold| left <= *threshold)
            .collect();
        passed.sort_by(f64::total_cmp);
        if let Some(most_urgent) = passed.first().copied() {
            if !decision.state.expiry_thresholds.contains(&most_urgent) {
                resolve_expiry(&mut decision, Resolution::Superseded);
                decision.raise_expiry = Some((most_urgent, days_left));
            }
        }
        let mut thresholds: Vec<f64> = Vec::new();
        for threshold in decision.state.expiry_thresholds.iter().chain(passed.iter()) {
            if !thresholds.contains(threshold) {
                thresholds.push(*threshold);
            }
        }
        thresholds.sort_by(|a, b| b.total_cmp(a));
        decision.state.expiry_thresholds = thresholds;
    }
    let has_run_a_week = facts
        .starts_at
        .is_none_or(|starts_at| now - starts_at >= Duration::days(UNDER_USE_DAYS));
    match settings.utilization_threshold {
        None => resolve_under_use(&mut decision, Resolution::TurnedOff),
        Some(threshold) => {
            if let (Some(used), true) = (facts.week_utilization_percent, has_run_a_week) {
                if used < threshold {
                    if decision.state.under_use_alert_id.is_none() {
                        decision.raise_under_use = Some(used);
                    }
                } else {
                    resolve_under_use(&mut decision, Resolution::Recovered);
                }
            }
        }
    }
    decision
}

/// An account's coverage of one kind, as last read (`CloudCoverageAlertEntry`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CoverageEntry {
    /// Its percent, when there was anything to cover.
    pub percent: Option<f64>,
    /// Its open alert.
    pub alert_id: Option<String>,
}

/// The coverage of each account and kind, by `"<account row id>|<kind>"`
/// (`CloudCoverageAlertState`).
pub type CoverageState = BTreeMap<String, CoverageEntry>;

/// `readCloudCoverageAlertState`: the coverage kept in the settings' alert state.
pub fn read_coverage_state(value: Option<&Value>) -> CoverageState {
    let mut state = CoverageState::new();
    let Some(coverage) = value
        .and_then(Value::as_object)
        .and_then(|record| record.get("coverage"))
        .and_then(Value::as_object)
    else {
        return state;
    };
    for (key, entry) in coverage {
        let Some(record) = entry.as_object() else {
            continue;
        };
        let percent = match record.get("percent") {
            None | Some(Value::Null) => None,
            Some(value) => Some(js::to_number(value)).filter(|p| p.is_finite()),
        };
        state.insert(
            key.clone(),
            CoverageEntry {
                percent,
                alert_id: read_alert_id(record.get("alertId")),
            },
        );
    }
    state
}

/// The coverage state as Node writes it in the settings: `{"coverage": {...}}`.
pub fn coverage_state_json(state: &CoverageState) -> Value {
    let mut coverage = Map::new();
    for (key, entry) in state {
        let mut record = Map::new();
        record.insert(
            "percent".to_string(),
            entry.percent.map_or(Value::Null, js::number_value),
        );
        if let Some(id) = &entry.alert_id {
            record.insert("alertId".to_string(), json!(id));
        }
        coverage.insert(key.clone(), Value::Object(record));
    }
    json!({ "coverage": coverage })
}

/// What the coverage's check decides (`CloudCoverageAlertDecision`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CoverageDecision {
    /// The alerts to raise: the key, the percent and the one before.
    pub raise: Vec<(String, f64, f64)>,
    /// The alerts to resolve: the key, the alert and why.
    pub resolve: Vec<(String, String, Resolution)>,
    /// What is remembered from now on.
    pub state: CoverageState,
}

/// `decideCloudCoverageAlerts`: an account's kind alerts once when its coverage drops below
/// the threshold from at or above it.
pub fn decide_coverage(
    readings: &[(String, Option<f64>)],
    previous: &CoverageState,
    threshold: Option<f64>,
    is_enabled: bool,
) -> CoverageDecision {
    let mut decision = CoverageDecision {
        state: previous.clone(),
        ..CoverageDecision::default()
    };
    let threshold = threshold.filter(|_| is_enabled);
    for (key, percent) in readings {
        let before = previous.get(key);
        let mut entry = CoverageEntry {
            percent: *percent,
            alert_id: before.and_then(|b| b.alert_id.clone()),
        };
        match (threshold, percent) {
            (None, _) => {
                if let Some(id) = entry.alert_id.take() {
                    decision
                        .resolve
                        .push((key.clone(), id, Resolution::TurnedOff));
                }
            }
            (Some(_), None) => {
                if let Some(id) = entry.alert_id.take() {
                    decision.resolve.push((key.clone(), id, Resolution::Ended));
                }
            }
            (Some(threshold), Some(percent)) if *percent < threshold => {
                let previous_percent = before.and_then(|b| b.percent);
                if let (None, Some(previous_percent)) = (&entry.alert_id, previous_percent) {
                    if previous_percent >= threshold {
                        decision
                            .raise
                            .push((key.clone(), *percent, previous_percent));
                    }
                }
            }
            (Some(_), Some(_)) => {
                if let Some(id) = entry.alert_id.take() {
                    decision
                        .resolve
                        .push((key.clone(), id, Resolution::Recovered));
                }
            }
        }
        decision.state.insert(key.clone(), entry);
    }
    decision
}

/// A commitment, as the evaluator reads it.
#[derive(Debug, Clone, Default)]
pub struct Commitment {
    /// Its row.
    pub id: Uuid,
    /// Its account's row.
    pub cloud_account_id: Option<Uuid>,
    /// Its cloud.
    pub provider: Option<String>,
    /// Its kind: savings-plans, reservations, committed-use-discounts.
    pub kind: Option<String>,
    /// Its cloud's id of it.
    pub commitment_id: Option<String>,
    /// Its name.
    pub name: Option<String>,
    /// What it is of: an instance type, a plan type.
    pub commitment_type: Option<String>,
    /// What it covers.
    pub covers: Option<String>,
    /// Its region.
    pub region: Option<String>,
    /// Its state.
    pub state: Option<String>,
    /// When it started.
    pub starts_at: Option<DateTime<Utc>>,
    /// When it ends.
    pub ends_at: Option<DateTime<Utc>>,
    /// Whether it renews itself.
    pub is_auto_renew: Option<bool>,
    /// Its currency.
    pub currency: Option<String>,
    /// How much of it was used over 30 days.
    pub utilization_percent: Option<f64>,
    /// How much of it was used over its last week.
    pub week_utilization_percent: Option<f64>,
    /// What it cost and covered.
    pub figures: Option<Value>,
    /// What it remembers of its alerts.
    pub alert_state: Option<Value>,
}

/// `getCloudCommitmentNoun`.
pub fn commitment_noun(provider: &str, kind: &str) -> &'static str {
    match provider {
        "aws" if kind == "savings-plans" => "Savings Plan",
        "aws" => "Reserved Instance",
        "azure" if kind == "savings-plans" => "Azure savings plan",
        "azure" => "Azure reservation",
        _ => "Committed use discount",
    }
}

/// `getCloudCommitmentKindLabel`.
pub fn kind_label(provider: &str, kind: &str) -> String {
    let own = match (provider, kind) {
        ("aws", "savings-plans") => Some("Savings Plans"),
        ("aws", "reservations") => Some("Reserved Instances"),
        ("azure", "savings-plans") => Some("Savings plans"),
        ("azure", "reservations") => Some("Reservations"),
        ("gcp", "committed-use-discounts") => Some("Committed use discounts"),
        _ => None,
    };
    let fallback = match kind {
        "savings-plans" => Some("Savings Plans"),
        "reservations" => Some("Reserved Instances"),
        "committed-use-discounts" => Some("Committed use discounts"),
        _ => None,
    };
    own.or(fallback).unwrap_or(kind).to_string()
}

/// `readCloudCommitmentFigures`: what a commitment cost and covered.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CommitmentFigures {
    /// The days they are of.
    pub days: f64,
    /// What it cost.
    pub commitment_cost: Option<f64>,
    /// What the usage it covered costs on demand.
    pub covered_on_demand_cost: Option<f64>,
    /// What its unused part cost over its last week.
    pub week_unused_cost: Option<f64>,
}

fn optional_number(value: Option<&Value>) -> Option<f64> {
    match value {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) if text.is_empty() => None,
        Some(value) => Some(js::to_number(value)).filter(|n| n.is_finite()),
    }
}

impl CommitmentFigures {
    /// `readCloudCommitmentFigures`.
    pub fn read(value: Option<&Value>) -> Option<Self> {
        let record = value?.as_object()?;
        let days = optional_number(record.get("days"));
        Some(Self {
            days: days.filter(|d| *d > 0.0).map_or(30.0, js::round),
            commitment_cost: optional_number(record.get("commitmentCost")),
            covered_on_demand_cost: optional_number(record.get("coveredOnDemandCost")),
            week_unused_cost: optional_number(record.get("weekUnusedCost")),
        })
    }
}

fn number_text(value: f64) -> String {
    js::to_string(&js::number_value(value))
}

/// The words of an alert.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitmentWords {
    /// Its title.
    pub title: String,
    /// Its description.
    pub description: String,
}

impl Commitment {
    fn noun(&self) -> &'static str {
        commitment_noun(
            self.provider.as_deref().unwrap_or_default(),
            self.kind.as_deref().unwrap_or_default(),
        )
    }

    fn display_name(&self) -> &str {
        self.name
            .as_deref()
            .filter(|n| !n.is_empty())
            .or(self.commitment_id.as_deref())
            .unwrap_or_default()
    }

    fn currency(&self) -> &str {
        self.currency
            .as_deref()
            .filter(|c| !c.is_empty())
            .unwrap_or("USD")
    }

    /// `describeExpiry`.
    pub fn describe_expiry(&self, account_scope: &str, days_left: i64) -> CommitmentWords {
        let noun = self.noun();
        let name = self.display_name();
        let currency = self.currency();
        let when = if days_left <= 0 {
            "today".to_string()
        } else {
            format!(
                "in {days_left} day{}",
                if days_left == 1 { "" } else { "s" }
            )
        };
        let end_day = self
            .ends_at
            .map(|ends_at| format_alert_day(&to_day(ends_at.date_naive()), true))
            .unwrap_or_default();
        let covers: Vec<&str> = [self.commitment_type.as_deref(), self.covers.as_deref()]
            .into_iter()
            .flatten()
            .filter(|part| !part.is_empty())
            .collect();
        let mut sentences = vec![format!(
            "{noun} {name} in {account_scope} ends {when}{}.",
            if end_day.is_empty() {
                String::new()
            } else {
                format!(", on {end_day}")
            }
        )];
        if !covers.is_empty() {
            sentences.push(format!("It covers {}.", covers.join(", ")));
        }
        let figures = CommitmentFigures::read(self.figures.as_ref());
        match figures {
            Some(CommitmentFigures {
                days,
                covered_on_demand_cost: Some(covered),
                commitment_cost: Some(cost),
                ..
            }) => {
                let to_month = PLAN_DAYS_PER_MONTH / days;
                let on_demand = covered * to_month;
                let more = on_demand - cost * to_month;
                sentences.push(format!(
                    "Over the last {} days it paid for usage that costs {} at on-demand rates, for {}. Once it ends, that usage costs about {} a month on demand{}.",
                    number_text(days),
                    format_amount(covered, currency),
                    format_amount(cost, currency),
                    format_amount(on_demand, currency),
                    if more > 0.0 {
                        format!(": {} a month more", format_amount(more, currency))
                    } else {
                        String::new()
                    }
                ));
            }
            _ => {
                // Node reads the column whether or not the cloud said it: an unknown use
                // reads as 0%.
                let used = self
                    .utilization_percent
                    .filter(|p| p.is_finite())
                    .unwrap_or(0.0);
                sentences.push(format!(
                    "Its cloud does not say what it covers in money; over the last 30 days it was {}% used.",
                    number_text(js::round(used))
                ));
            }
        }
        sentences.push(
            "Its renewal plan, with what to buy and what it saves, is on Cloud > Spend > Commitments."
                .to_string(),
        );
        CommitmentWords {
            title: format!("{noun} {name} ends {when}"),
            description: sentences.join(" "),
        }
    }

    /// `describeUnderUse`.
    pub fn describe_under_use(
        &self,
        account_scope: &str,
        used: f64,
        threshold: f64,
    ) -> CommitmentWords {
        let noun = self.noun();
        let name = self.display_name();
        let percent = number_text(js::round(used));
        let currency = self.currency();
        let mut sentences = vec![format!(
            "{noun} {name} in {account_scope} was {percent}% used over the last 7 days, under the {}% commitments alert at.",
            number_text(threshold)
        )];
        if let Some(unused) =
            CommitmentFigures::read(self.figures.as_ref()).and_then(|f| f.week_unused_cost)
        {
            sentences.push(format!(
                "Its unused part cost {} this week, about {} a month.",
                format_amount(unused, currency),
                format_amount(unused * PLAN_DAYS_PER_MONTH / 7.0, currency)
            ));
        }
        sentences.push(
            "Move eligible usage onto it, or renew it smaller when it ends: its renewal plan is on Cloud > Spend > Commitments."
                .to_string(),
        );
        CommitmentWords {
            title: format!("{noun} {name} was {percent}% used over the last 7 days"),
            description: sentences.join(" "),
        }
    }
}

/// `describeCoverage`.
#[allow(clippy::too_many_arguments)]
pub fn describe_coverage(
    provider: &str,
    kind: &str,
    account_scope: &str,
    percent: f64,
    previous_percent: f64,
    threshold: f64,
    on_demand_spend: f64,
    currency: &str,
) -> CommitmentWords {
    let label = kind_label(provider, kind);
    let percent = number_text(js::round(percent));
    CommitmentWords {
        title: format!("{label} cover {percent}% of {account_scope}'s eligible spend"),
        description: format!(
            "Over the last 30 days, {label} covered {percent}% of the spend in {account_scope} they could cover, down from {}%, under the {}% commitments alert at. {} ran at on-demand rates. A commitment may have ended: Cloud > Spend > Commitments says what to renew or buy.",
            number_text(js::round(previous_percent)),
            number_text(threshold),
            format_amount(on_demand_spend, currency)
        ),
    }
}

/// `hasQueuedCloudCommitmentRenewal`: a commitment like it is queued to start by a day after
/// it ends.
pub fn has_queued_renewal(commitment: &Commitment, all: &[Commitment]) -> bool {
    let Some(ends_at) = commitment.ends_at else {
        return false;
    };
    let until = ends_at + Duration::days(1);
    all.iter().any(|other| {
        other.id != commitment.id
            && other.state.as_deref() == Some("queued")
            && other.provider == commitment.provider
            && other.kind == commitment.kind
            && other.cloud_account_id == commitment.cloud_account_id
            && other.commitment_type.as_deref().unwrap_or_default()
                == commitment.commitment_type.as_deref().unwrap_or_default()
            && (commitment.region.as_deref().is_none_or(str::is_empty)
                || other.region == commitment.region)
            && other.starts_at.is_some_and(|starts_at| starts_at <= until)
    })
}

/// A project's commitment alert settings (`CloudCommitmentAlertConfiguration`).
#[derive(Debug, Clone, PartialEq)]
pub struct Configuration {
    /// The settings' row.
    pub setting_id: Uuid,
    /// What decides a commitment's alerts.
    pub settings: CommitmentSettings,
    /// The coverage below which an account alerts; none for never.
    pub coverage_threshold: Option<f64>,
    /// The alerts' severity.
    pub severity_id: Option<Uuid>,
    /// The on-call policies they page.
    pub on_call_policy_ids: Vec<Uuid>,
    /// The people who own them.
    pub owner_user_ids: Vec<Uuid>,
    /// The teams who own them.
    pub owner_team_ids: Vec<Uuid>,
    /// What the coverage's alerts remember.
    pub alert_state: Option<Value>,
}

const SETTING_SELECT: &str = r#"
    SELECT s."_id", s."isCommitmentAlertsEnabled", s."commitmentExpiryAlertDays",
           s."commitmentUtilizationThreshold"::float8 AS "commitmentUtilizationThreshold",
           s."commitmentCoverageThreshold"::float8 AS "commitmentCoverageThreshold",
           s."commitmentAlertSeverityId", s."commitmentAlertState",
           ARRAY(SELECT j."onCallDutyPolicyId" FROM "CloudCostSettingOnCallDutyPolicy" j
                   JOIN "OnCallDutyPolicy" p ON p."_id" = j."onCallDutyPolicyId" AND p."deletedAt" IS NULL
                  WHERE j."cloudCostSettingId" = s."_id" ORDER BY j."onCallDutyPolicyId") AS "onCallDutyPolicyIds",
           ARRAY(SELECT j."userId" FROM "CloudCostSettingOwnerUser" j
                   JOIN "User" u ON u."_id" = j."userId" AND u."deletedAt" IS NULL
                  WHERE j."cloudCostSettingId" = s."_id" ORDER BY j."userId") AS "ownerUserIds",
           ARRAY(SELECT j."teamId" FROM "CloudCostSettingOwnerTeam" j
                   JOIN "Team" t ON t."_id" = j."teamId" AND t."deletedAt" IS NULL
                  WHERE j."cloudCostSettingId" = s."_id" ORDER BY j."teamId") AS "ownerTeamIds"
      FROM "CloudCostSetting" s
     WHERE s."projectId" = $1 AND s."deletedAt" IS NULL
     ORDER BY s."createdAt" ASC
     LIMIT 1"#;

async fn read_configuration(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Option<Configuration>, sqlx::Error> {
    let Some(row) = sqlx::query(SETTING_SELECT)
        .bind(project_id)
        .fetch_optional(pool)
        .await?
    else {
        return Ok(None);
    };
    Ok(Some(Configuration {
        setting_id: row.try_get("_id")?,
        settings: CommitmentSettings {
            is_enabled: row.try_get::<Option<bool>, _>("isCommitmentAlertsEnabled")? != Some(false),
            expiry_days: read_expiry_days(
                row.try_get::<Option<String>, _>("commitmentExpiryAlertDays")?
                    .as_deref(),
            ),
            utilization_threshold: read_percent_threshold(
                row.try_get("commitmentUtilizationThreshold")?,
                Some(DEFAULT_UTILIZATION_THRESHOLD),
            ),
        },
        // A column read back is there, set or not: unset is off.
        coverage_threshold: read_percent_threshold(
            row.try_get("commitmentCoverageThreshold")?,
            None,
        ),
        severity_id: row.try_get("commitmentAlertSeverityId")?,
        on_call_policy_ids: row.try_get("onCallDutyPolicyIds")?,
        owner_user_ids: row.try_get("ownerUserIds")?,
        owner_team_ids: row.try_get("ownerTeamIds")?,
        alert_state: row.try_get("commitmentAlertState")?,
    }))
}

/// `CloudCostSettingService.getOrCreateForProject`: the project's settings, made with the
/// defaults the first time.
pub async fn configuration_of(
    deps: &ExecutorDeps,
    project_id: Uuid,
) -> Result<Configuration, DbError> {
    let read = |err: sqlx::Error| DbError::Database(err.to_string());
    if let Some(configuration) = read_configuration(&deps.pool, project_id)
        .await
        .map_err(read)?
    {
        return Ok(configuration);
    }
    let table = find_table("CloudCostSetting")
        .ok_or_else(|| DbError::NotFound("CloudCostSetting".to_string()))?;
    let mut data = Map::new();
    data.insert("projectId".to_string(), json!(project_id.to_string()));
    // Another caller may make it first: theirs is read below.
    if let Err(err) = deps
        .service
        .create_with(table, CreateBy::new(data, InteractionProps::root()))
        .await
    {
        tracing::debug!(project_id = %project_id, error = %err, "Cloud cost settings were not made here");
    }
    read_configuration(&deps.pool, project_id)
        .await
        .map_err(read)?
        .ok_or_else(|| {
            DbError::BadData(
                "Cloud cost settings could not be created for this project.".to_string(),
            )
        })
}

/// An account, as the coverage reads it.
#[derive(Debug, Clone)]
struct Account {
    id: Uuid,
    provider: String,
    scope: String,
    savings_summary: Option<Value>,
}

/// The states a summary may be in (`CloudCostState`).
const COST_STATES: [&str; 5] = ["reading", "not-allowed", "not-set-up", "failed", "queued"];

/// One kind's coverage of an account's commitments summary (`CloudCommitmentKindFigures`).
#[derive(Debug, Clone, PartialEq)]
pub struct KindFigures {
    /// Its kind.
    pub kind: String,
    /// The spend its commitments covered.
    pub covered_spend: f64,
    /// The spend they could have covered, at on-demand rates.
    pub on_demand_spend: f64,
}

/// `readCloudAccountSavingsSummary(...).commitments`, when it was read: its currency and each
/// kind's figures.
pub fn read_commitments_summary(value: Option<&Value>) -> Option<(String, Vec<KindFigures>)> {
    let savings = value?.as_object()?;
    let state = savings.get("state")?.as_str()?;
    if !COST_STATES.contains(&state) {
        return None;
    }
    let commitments = savings.get("commitments")?.as_object()?;
    let summary_state = commitments.get("state")?.as_str()?;
    if summary_state != "reading" {
        return None;
    }
    let amount = |value: Option<&Value>| {
        let amount = value.map_or(f64::NAN, js::to_number);
        if amount.is_finite() {
            amount.max(0.0)
        } else {
            0.0
        }
    };
    let kinds = commitments
        .get("kinds")
        .and_then(Value::as_array)
        .map(|kinds| {
            kinds
                .iter()
                .filter_map(|entry| {
                    let record = entry.as_object()?;
                    let kind = record.get("kind")?.as_str()?;
                    if !["savings-plans", "reservations", "committed-use-discounts"].contains(&kind)
                    {
                        return None;
                    }
                    Some(KindFigures {
                        kind: kind.to_string(),
                        covered_spend: amount(record.get("coveredSpend")),
                        on_demand_spend: amount(record.get("onDemandSpend")),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let currency = commitments
        .get("currency")
        .and_then(Value::as_str)
        .filter(|c| !c.is_empty())
        .map_or_else(|| "USD".to_string(), str::to_uppercase);
    Some((currency, kinds))
}

/// `getCloudCommitmentCoveragePercent`: the covered share of what could be covered, none
/// when nothing could.
pub fn coverage_percent(figures: &KindFigures) -> Option<f64> {
    let covered = figures.covered_spend.max(0.0);
    let whole = covered + figures.on_demand_spend.max(0.0);
    if !whole.is_finite() || whole <= 0.0 {
        return None;
    }
    Some((covered / whole * 100.0).clamp(0.0, 100.0))
}

/// One run of the evaluator.
#[derive(Debug)]
pub struct CommitmentEvaluator<'a> {
    deps: &'a ExecutorDeps,
}

impl<'a> CommitmentEvaluator<'a> {
    /// A run reading and writing through `deps`.
    pub fn new(deps: &'a ExecutorDeps) -> Self {
        Self { deps }
    }

    fn pool(&self) -> &PgPool {
        &self.deps.pool
    }

    /// The projects with commitments or cloud cost settings.
    pub async fn projects(&self) -> Result<Vec<Uuid>, sqlx::Error> {
        sqlx::query_scalar(
            r#"SELECT "projectId" FROM (
                   (SELECT "projectId" FROM "CloudCommitment" WHERE "deletedAt" IS NULL
                     ORDER BY "createdAt" DESC LIMIT $1)
                   UNION
                   (SELECT "projectId" FROM "CloudCostSetting" WHERE "deletedAt" IS NULL
                     ORDER BY "createdAt" DESC LIMIT $1)
               ) p
               ORDER BY "projectId""#,
        )
        .bind(ROWS_AT_MOST)
        .fetch_all(self.pool())
        .await
    }

    async fn commitments(&self, project_id: Uuid) -> Result<Vec<Commitment>, sqlx::Error> {
        let rows = sqlx::query(
            r#"SELECT "_id", "cloudAccountId", "provider", "kind", "commitmentId", "name",
                      "commitmentType", "covers", "region", "state", "startsAt", "endsAt",
                      "isAutoRenew", "currency",
                      "utilizationPercent"::float8 AS "utilizationPercent",
                      "weekUtilizationPercent"::float8 AS "weekUtilizationPercent",
                      "figures", "alertState"
               FROM "CloudCommitment"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "endsAt" ASC, "_id" ASC
               LIMIT $2"#,
        )
        .bind(project_id)
        .bind(ROWS_AT_MOST)
        .fetch_all(self.pool())
        .await?;
        let mut commitments = Vec::with_capacity(rows.len());
        for row in &rows {
            commitments.push(Commitment {
                id: row.try_get("_id")?,
                cloud_account_id: row.try_get("cloudAccountId")?,
                provider: row.try_get("provider")?,
                kind: row.try_get("kind")?,
                commitment_id: row.try_get("commitmentId")?,
                name: row.try_get("name")?,
                commitment_type: row.try_get("commitmentType")?,
                covers: row.try_get("covers")?,
                region: row.try_get("region")?,
                state: row.try_get("state")?,
                starts_at: row.try_get("startsAt")?,
                ends_at: row.try_get("endsAt")?,
                is_auto_renew: row.try_get("isAutoRenew")?,
                currency: row.try_get("currency")?,
                utilization_percent: row.try_get("utilizationPercent")?,
                week_utilization_percent: row.try_get("weekUtilizationPercent")?,
                figures: row.try_get("figures")?,
                alert_state: row.try_get("alertState")?,
            });
        }
        Ok(commitments)
    }

    async fn accounts(&self, project_id: Uuid) -> Result<Vec<Account>, sqlx::Error> {
        let rows = sqlx::query(
            r#"SELECT "_id", "name", "provider", "accountId", "savingsSummary" FROM "CloudAccount"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC, "_id" ASC
               LIMIT $2"#,
        )
        .bind(project_id)
        .bind(ROWS_AT_MOST)
        .fetch_all(self.pool())
        .await?;
        let mut accounts = Vec::with_capacity(rows.len());
        for row in &rows {
            let name: Option<String> = row.try_get("name")?;
            let provider: Option<String> = row.try_get("provider")?;
            let account_id: Option<String> = row.try_get("accountId")?;
            accounts.push(Account {
                id: row.try_get("_id")?,
                scope: account_scope(name.as_deref(), provider.as_deref(), account_id.as_deref()),
                provider: provider.unwrap_or_default(),
                savings_summary: row.try_get("savingsSummary")?,
            });
        }
        Ok(accounts)
    }

    /// `raise`: the alert of `fingerprint` - the one open, or a new one; `None` when none was
    /// raised.
    async fn raise(
        &self,
        project_id: Uuid,
        fingerprint: String,
        words: CommitmentWords,
        configuration: &Configuration,
    ) -> Result<Option<Uuid>, DbError> {
        if let Some(open) = open_alert(self.pool(), project_id, &fingerprint).await? {
            return Ok(Some(open));
        }
        let Some(severity_id) =
            severity_id(self.pool(), project_id, configuration.severity_id).await?
        else {
            tracing::error!(
                project_id = %project_id,
                "Cloud commitments of project {project_id}: the project has no alert severity, so an alert could not be raised."
            );
            return Ok(None);
        };
        create_alert(
            self.deps,
            &NewAlert {
                project_id,
                title: words.title,
                description: words.description,
                root_cause: None,
                severity_id,
                fingerprint,
                on_call_policy_ids: configuration.on_call_policy_ids.clone(),
                owner_user_ids: configuration.owner_user_ids.clone(),
                owner_teams_ids: configuration.owner_team_ids.clone(),
                open_stack_cloud_ids: Vec::new(),
                label_ids: Vec::new(),
            },
        )
        .await
    }

    async fn resolve(&self, project_id: Uuid, alert_id: &str, reason: Resolution) {
        if let Ok(alert_id) = Uuid::parse_str(alert_id) {
            resolve_alert(
                self.deps,
                project_id,
                alert_id,
                reason.words(),
                "cloud commitment",
            )
            .await;
        }
    }

    /// `resolveGone`: resolves every open alert left behind by commitments removed during a
    /// complete inventory read.
    pub async fn resolve_gone(&self, project_id: Uuid, alert_ids: &[String]) {
        for alert_id in alert_ids {
            self.resolve(project_id, alert_id, Resolution::Gone).await;
        }
    }

    /// `evaluateCommitment`: returns whether its state was written.
    async fn evaluate_commitment(
        &self,
        project_id: Uuid,
        commitment: &Commitment,
        all: &[Commitment],
        configuration: &Configuration,
        account: Option<&Account>,
        now: DateTime<Utc>,
    ) -> Result<bool, DbError> {
        let previous = CommitmentAlertState::read(commitment.alert_state.as_ref());
        let facts = CommitmentFacts {
            state: CommitmentState::read(commitment.state.as_deref()),
            starts_at: commitment.starts_at,
            ends_at: commitment.ends_at,
            is_auto_renew: commitment.is_auto_renew == Some(true),
            has_queued_renewal: has_queued_renewal(commitment, all),
            // As Node's `Number(...)`: a figure that is not a number is judged, never skipped.
            week_utilization_percent: commitment.week_utilization_percent,
            is_listed: true,
        };
        let mut decision = decide_commitment(&facts, &previous, &configuration.settings, now);
        for (alert_id, reason) in &decision.resolve {
            self.resolve(project_id, alert_id, *reason).await;
        }
        let scope =
            account.map_or_else(|| "its cloud".to_string(), |account| account.scope.clone());
        if let Some((threshold, days_left)) = decision.raise_expiry {
            let words = commitment.describe_expiry(&scope, days_left);
            let fingerprint = format!(
                "cloud-commitment:{}:expiry-{}",
                commitment.id,
                number_text(threshold)
            );
            if let Some(alert_id) = self
                .raise(project_id, fingerprint, words, configuration)
                .await?
            {
                decision.state.expiry_alert_id = Some(alert_id.to_string());
            }
        }
        if let (Some(used), Some(threshold)) = (
            decision.raise_under_use,
            configuration.settings.utilization_threshold,
        ) {
            let words = commitment.describe_under_use(&scope, used, threshold);
            let fingerprint = format!("cloud-commitment:{}:under-use", commitment.id);
            if let Some(alert_id) = self
                .raise(project_id, fingerprint, words, configuration)
                .await?
            {
                decision.state.under_use_alert_id = Some(alert_id.to_string());
            }
        }
        if decision.state.to_json() == previous.to_json() {
            return Ok(false);
        }
        sqlx::query(
            r#"UPDATE "CloudCommitment"
               SET "alertState" = $2, "updatedAt" = NOW(), "version" = "version" + 1
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(commitment.id)
        .bind(decision.state.to_json())
        .execute(self.pool())
        .await
        .map_err(|err| DbError::Database(err.to_string()))?;
        Ok(true)
    }

    /// `evaluateCoverage`.
    async fn evaluate_coverage(
        &self,
        project_id: Uuid,
        configuration: &Configuration,
        accounts: &[Account],
    ) -> Result<(), DbError> {
        let mut readings: Vec<(String, Option<f64>)> = Vec::new();
        let mut facts: HashMap<String, (&Account, KindFigures, String)> = HashMap::new();
        for account in accounts {
            let Some((currency, kinds)) =
                read_commitments_summary(account.savings_summary.as_ref())
            else {
                continue;
            };
            for figures in kinds {
                let key = format!("{}|{}", account.id, figures.kind);
                readings.push((key.clone(), coverage_percent(&figures)));
                facts.insert(key, (account, figures, currency.clone()));
            }
        }
        let previous = read_coverage_state(configuration.alert_state.as_ref());
        let mut decision = decide_coverage(
            &readings,
            &previous,
            configuration.coverage_threshold,
            configuration.settings.is_enabled,
        );
        for (_, alert_id, reason) in &decision.resolve {
            self.resolve(project_id, alert_id, *reason).await;
        }
        for (key, percent, previous_percent) in decision.raise.clone() {
            let (Some((account, figures, currency)), Some(threshold)) =
                (facts.get(&key), configuration.coverage_threshold)
            else {
                continue;
            };
            let words = describe_coverage(
                &account.provider,
                &figures.kind,
                &account.scope,
                percent,
                previous_percent,
                threshold,
                figures.on_demand_spend,
                currency,
            );
            let fingerprint = format!("cloud-commitment-coverage:{key}");
            if let Some(alert_id) = self
                .raise(project_id, fingerprint, words, configuration)
                .await?
            {
                if let Some(entry) = decision.state.get_mut(&key) {
                    entry.alert_id = Some(alert_id.to_string());
                }
            }
        }
        if decision.state == previous {
            return Ok(());
        }
        sqlx::query(
            r#"UPDATE "CloudCostSetting"
               SET "commitmentAlertState" = $2, "updatedAt" = NOW(), "version" = "version" + 1
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(configuration.setting_id)
        .bind(coverage_state_json(&decision.state))
        .execute(self.pool())
        .await
        .map_err(|err| DbError::Database(err.to_string()))?;
        Ok(())
    }

    /// `evaluateProject`: each commitment of the project, then its accounts' coverage.
    pub async fn evaluate_project(
        &self,
        project_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<u64, DbError> {
        let configuration = configuration_of(self.deps, project_id).await?;
        let read = |err: sqlx::Error| DbError::Database(err.to_string());
        let accounts = self.accounts(project_id).await.map_err(read)?;
        let commitments = self.commitments(project_id).await.map_err(read)?;
        let mut written = 0;
        for commitment in &commitments {
            let account = accounts
                .iter()
                .find(|account| Some(account.id) == commitment.cloud_account_id);
            if self
                .evaluate_commitment(
                    project_id,
                    commitment,
                    &commitments,
                    &configuration,
                    account,
                    now,
                )
                .await?
            {
                written += 1;
            }
        }
        self.evaluate_coverage(project_id, &configuration, &accounts)
            .await?;
        Ok(written)
    }
}

/// What a run did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommitmentRunReport {
    /// The projects checked.
    pub projects: u64,
    /// The commitments whose alert state was written.
    pub written: u64,
    /// The projects the run had no time left for.
    pub left_for_later: u64,
    /// The projects whose commitments could not be checked, each with why.
    pub failed: Vec<(Uuid, String)>,
}

/// `evaluateAll`: each project with commitments or cloud cost settings, from just after the
/// one the last run started last, until `deadline` passes (`JobRotation`).
pub async fn evaluate_all_commitments(
    deps: &ExecutorDeps,
    ctx: &WorkerJobContext,
) -> Result<CommitmentRunReport, sqlx::Error> {
    let evaluator = CommitmentEvaluator::new(deps);
    let projects = evaluator.projects().await?;
    let cursor = if projects.is_empty() {
        None
    } else {
        read_cursor(deps.cache.as_ref(), EVALUATE_COMMITMENTS_JOB).await
    };
    let projects = order_for_rotation(
        projects,
        |project| Some(project.to_string()),
        cursor.as_deref(),
    );
    let mut rotation = RotationRun::new(deps.cache.as_ref(), EVALUATE_COMMITMENTS_JOB);
    let mut report = CommitmentRunReport::default();
    for (index, (key, project_id)) in projects.iter().enumerate() {
        if !rotation.begin(key, &ctx.deadline).await {
            report.left_for_later = (projects.len() - index) as u64;
            break;
        }
        match evaluator.evaluate_project(*project_id, Utc::now()).await {
            Ok(written) => {
                report.projects += 1;
                report.written += written;
            }
            Err(err) => {
                tracing::error!(
                    project_id = %project_id,
                    "Cloud commitments of project {project_id} could not be checked: {err}"
                );
                report.failed.push((*project_id, err.to_string()));
            }
        }
    }
    rotation.finish(projects.len());
    Ok(report)
}

/// The run's outcome: failed, naming each project whose commitments could not be checked.
pub fn commitment_run_result(
    report: &CommitmentRunReport,
) -> Result<JobExecutionResult, HandlerError> {
    let summary = format!(
        "Checked the cloud commitments of {} project(s), writing the alert state of {}; {} project(s) left for the next run.",
        report.projects, report.written, report.left_for_later
    );
    if report.failed.is_empty() {
        return Ok(JobExecutionResult {
            records_processed: report.projects,
            summary,
        });
    }
    let failures: Vec<String> = report
        .failed
        .iter()
        .map(|(project, err)| format!("{project}: {err}"))
        .collect();
    Err(HandlerError::Failed(format!(
        "The cloud commitments of {} project(s) could not be checked ({ISSUE}). {summary} {}",
        report.failed.len(),
        failures.join(" ")
    )))
}

#[derive(Debug)]
struct EvaluateCommitmentsExecutor {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for EvaluateCommitmentsExecutor {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let report = evaluate_all_commitments(&self.deps, ctx)
            .await
            .map_err(|err| {
                HandlerError::Failed(format!("The cloud commitments could not be read: {err}"))
            })?;
        commitment_run_result(&report)
    }
}

/// Puts `Cloud:EvaluateCloudCommitments` on the worker's executors.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    registry.register_job(
        EVALUATE_COMMITMENTS_JOB,
        Arc::new(EvaluateCommitmentsExecutor { deps: deps.clone() }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use ou_cache::LocalCacheBackend;
    use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
    use ou_workers::catalog::find_job_spec;
    use ou_workers::execution::JobDeadline;
    use ou_workers::queues::QueueName;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn at(y: i32, m: u32, d: u32) -> Result<DateTime<Utc>, Box<dyn std::error::Error>> {
        Utc.with_ymd_and_hms(y, m, d, 12, 0, 0)
            .single()
            .ok_or_else(|| "not a time".into())
    }

    fn settings() -> CommitmentSettings {
        CommitmentSettings {
            is_enabled: true,
            expiry_days: DEFAULT_EXPIRY_DAYS.to_vec(),
            utilization_threshold: Some(80.0),
        }
    }

    fn facts(ends_at: DateTime<Utc>) -> CommitmentFacts {
        CommitmentFacts {
            state: CommitmentState::Active,
            starts_at: None,
            ends_at: Some(ends_at),
            is_auto_renew: false,
            has_queued_renewal: false,
            week_utilization_percent: None,
            is_listed: true,
        }
    }

    #[test]
    fn expiry_days_read_as_node_reads_them() {
        assert_eq!(read_expiry_days(Some("90, 30, 7")), vec![90.0, 30.0, 7.0]);
        assert_eq!(read_expiry_days(Some("7;30 30، 60")), vec![60.0, 30.0, 7.0]);
        assert_eq!(
            read_expiry_days(Some("soon, 0, 2000")),
            vec![90.0, 30.0, 7.0]
        );
        assert_eq!(read_expiry_days(None), vec![90.0, 30.0, 7.0]);
        assert_eq!(read_percent_threshold(Some(0.0), Some(80.0)), Some(80.0));
        assert_eq!(read_percent_threshold(Some(55.0), None), Some(55.0));
        assert_eq!(read_percent_threshold(None, None), None);
    }

    #[test]
    fn an_end_alerts_at_the_nearest_day_passed_once() -> TestResult {
        let now = at(2026, 11, 20)?;
        let ends_at = now + Duration::days(25);
        let first = decide_commitment(
            &facts(ends_at),
            &CommitmentAlertState::default(),
            &settings(),
            now,
        );
        assert_eq!(first.raise_expiry, Some((30.0, 25)));
        assert_eq!(first.state.expiry_thresholds, vec![90.0, 30.0]);
        let mut state = first.state.clone();
        state.expiry_alert_id = Some("a1".to_string());
        let again = decide_commitment(&facts(ends_at), &state, &settings(), now);
        assert_eq!(again.raise_expiry, None);
        assert!(again.resolve.is_empty());
        let nearer = decide_commitment(&facts(now + Duration::days(6)), &state, &settings(), now);
        assert_eq!(nearer.raise_expiry, Some((7.0, 6)));
        assert_eq!(
            nearer.resolve,
            vec![("a1".to_string(), Resolution::Superseded)]
        );
        Ok(())
    }

    #[test]
    fn a_renewal_or_an_end_resolves_the_alert() -> TestResult {
        let now = at(2026, 11, 20)?;
        let state = CommitmentAlertState {
            expiry_thresholds: vec![30.0],
            expiry_alert_id: Some("a1".to_string()),
            under_use_alert_id: Some("u1".to_string()),
        };
        let mut renewing = facts(now + Duration::days(20));
        renewing.is_auto_renew = true;
        let renewed = decide_commitment(&renewing, &state, &settings(), now);
        assert_eq!(
            renewed.resolve,
            vec![("a1".to_string(), Resolution::Renewed)]
        );
        let ended = decide_commitment(&facts(now - Duration::days(1)), &state, &settings(), now);
        assert_eq!(
            ended.resolve,
            vec![
                ("a1".to_string(), Resolution::Ended),
                ("u1".to_string(), Resolution::Ended)
            ]
        );
        let mut off = settings();
        off.is_enabled = false;
        let turned_off = decide_commitment(&facts(now + Duration::days(20)), &state, &off, now);
        assert_eq!(turned_off.resolve.len(), 2);
        assert_eq!(turned_off.state.expiry_alert_id, None);
        Ok(())
    }

    #[test]
    fn low_use_alerts_after_a_week_and_recovers() -> TestResult {
        let now = at(2026, 11, 20)?;
        let mut low = facts(now + Duration::days(300));
        low.week_utilization_percent = Some(42.4);
        low.starts_at = Some(now - Duration::days(3));
        let too_soon = decide_commitment(&low, &CommitmentAlertState::default(), &settings(), now);
        assert_eq!(too_soon.raise_under_use, None);
        low.starts_at = Some(now - Duration::days(8));
        let under = decide_commitment(&low, &CommitmentAlertState::default(), &settings(), now);
        assert_eq!(under.raise_under_use, Some(42.4));
        let state = CommitmentAlertState {
            under_use_alert_id: Some("u1".to_string()),
            ..CommitmentAlertState::default()
        };
        low.week_utilization_percent = Some(95.0);
        let recovered = decide_commitment(&low, &state, &settings(), now);
        assert_eq!(
            recovered.resolve,
            vec![("u1".to_string(), Resolution::Recovered)]
        );
        Ok(())
    }

    #[test]
    fn coverage_alerts_when_it_drops_below_the_threshold() {
        let previous = BTreeMap::from([(
            "acc|savings-plans".to_string(),
            CoverageEntry {
                percent: Some(75.0),
                alert_id: None,
            },
        )]);
        let readings = vec![
            ("acc|savings-plans".to_string(), Some(40.0)),
            ("acc|reservations".to_string(), Some(10.0)),
        ];
        let decision = decide_coverage(&readings, &previous, Some(60.0), true);
        assert_eq!(
            decision.raise,
            vec![("acc|savings-plans".to_string(), 40.0, 75.0)]
        );
        assert_eq!(
            decision.state.get("acc|reservations").map(|e| e.percent),
            Some(Some(10.0))
        );
        assert_eq!(
            coverage_state_json(&decision.state),
            json!({"coverage": {"acc|reservations": {"percent": 10}, "acc|savings-plans": {"percent": 40}}})
        );
    }

    #[test]
    fn a_commitments_alerts_read_as_node_writes_them() -> TestResult {
        let commitment = Commitment {
            provider: Some("aws".to_string()),
            kind: Some("reservations".to_string()),
            name: Some("web-ri".to_string()),
            commitment_type: Some("m5.large".to_string()),
            covers: Some("Linux".to_string()),
            currency: Some("USD".to_string()),
            ends_at: Some(at(2026, 12, 15)?),
            figures: Some(
                json!({"days": 30, "coveredOnDemandCost": 300, "commitmentCost": 200, "weekUnusedCost": 14}),
            ),
            ..Commitment::default()
        };
        let expiry = commitment.describe_expiry("the web account (AWS 1)", 25);
        assert_eq!(expiry.title, "Reserved Instance web-ri ends in 25 days");
        assert_eq!(
            expiry.description,
            "Reserved Instance web-ri in the web account (AWS 1) ends in 25 days, on December 15, 2026. It covers m5.large, Linux. Over the last 30 days it paid for usage that costs $300.00 at on-demand rates, for $200.00. Once it ends, that usage costs about $304.38 a month on demand: $101.46 a month more. Its renewal plan, with what to buy and what it saves, is on Cloud > Spend > Commitments."
        );
        let under = commitment.describe_under_use("the web account (AWS 1)", 42.4, 80.0);
        assert_eq!(
            under.title,
            "Reserved Instance web-ri was 42% used over the last 7 days"
        );
        assert_eq!(
            under.description,
            "Reserved Instance web-ri in the web account (AWS 1) was 42% used over the last 7 days, under the 80% commitments alert at. Its unused part cost $14.00 this week, about $60.88 a month. Move eligible usage onto it, or renew it smaller when it ends: its renewal plan is on Cloud > Spend > Commitments."
        );
        let coverage = describe_coverage(
            "azure",
            "savings-plans",
            "the x account (Azure 1)",
            40.2,
            75.0,
            60.0,
            1234.5,
            "USD",
        );
        assert_eq!(
            coverage.title,
            "Savings plans cover 40% of the x account (Azure 1)'s eligible spend"
        );
        Ok(())
    }

    #[test]
    fn a_queued_renewal_like_it_counts() -> TestResult {
        let ends_at = at(2026, 12, 15)?;
        let active = Commitment {
            id: Uuid::new_v4(),
            provider: Some("aws".to_string()),
            kind: Some("reservations".to_string()),
            state: Some("active".to_string()),
            commitment_type: Some("m5.large".to_string()),
            ends_at: Some(ends_at),
            ..Commitment::default()
        };
        let queued = Commitment {
            id: Uuid::new_v4(),
            state: Some("queued".to_string()),
            starts_at: Some(ends_at + Duration::hours(12)),
            ends_at: None,
            ..active.clone()
        };
        assert!(has_queued_renewal(
            &active,
            &[active.clone(), queued.clone()]
        ));
        let other_type = Commitment {
            commitment_type: Some("m5.xlarge".to_string()),
            ..queued
        };
        assert!(!has_queued_renewal(&active, &[active.clone(), other_type]));
        Ok(())
    }

    #[test]
    fn days_left_round_down() -> TestResult {
        let now = at(2026, 11, 20)?;
        assert_eq!(days_left(now + Duration::hours(47), now), 1);
        assert_eq!(days_left(now - Duration::hours(1), now), -1);
        Ok(())
    }

    #[test]
    fn coverage_decisions_nouns_labels_figures_and_run_results_cover_all_variants() -> TestResult {
        // commitment_noun & kind_label across all cloud/kind variants
        assert_eq!(commitment_noun("aws", "savings-plans"), "Savings Plan");
        assert_eq!(commitment_noun("aws", "reservations"), "Reserved Instance");
        assert_eq!(
            commitment_noun("azure", "savings-plans"),
            "Azure savings plan"
        );
        assert_eq!(
            commitment_noun("azure", "reservations"),
            "Azure reservation"
        );
        assert_eq!(
            commitment_noun("gcp", "committed-use-discounts"),
            "Committed use discount"
        );
        assert_eq!(kind_label("aws", "savings-plans"), "Savings Plans");
        assert_eq!(kind_label("aws", "reservations"), "Reserved Instances");
        assert_eq!(kind_label("azure", "savings-plans"), "Savings plans");
        assert_eq!(kind_label("azure", "reservations"), "Reservations");
        assert_eq!(
            kind_label("gcp", "committed-use-discounts"),
            "Committed use discounts"
        );
        assert_eq!(kind_label("other", "savings-plans"), "Savings Plans");
        assert_eq!(kind_label("other", "reservations"), "Reserved Instances");
        assert_eq!(
            kind_label("other", "committed-use-discounts"),
            "Committed use discounts"
        );
        assert_eq!(kind_label("other", "custom-kind"), "custom-kind");

        // CommitmentFigures::read edge cases
        assert!(CommitmentFigures::read(None).is_none());
        assert!(CommitmentFigures::read(Some(&json!("not-obj"))).is_none());
        let figs = CommitmentFigures::read(Some(&json!({
            "days": 30,
            "commitmentCost": "",
            "coveredOnDemandCost": null,
            "weekUnusedCost": 25.5
        })))
        .ok_or("figs")?;
        assert_eq!(figs.commitment_cost, None);
        assert_eq!(figs.covered_on_demand_cost, None);
        assert_eq!(figs.week_unused_cost, Some(25.5));

        // decide_coverage: TurnedOff, Ended, crossing below threshold (raise), Recovered
        let prev = BTreeMap::from([
            (
                "k-off".to_string(),
                CoverageEntry {
                    percent: Some(50.0),
                    alert_id: Some("a-1".into()),
                },
            ),
            (
                "k-end".to_string(),
                CoverageEntry {
                    percent: Some(50.0),
                    alert_id: Some("a-2".into()),
                },
            ),
            (
                "k-drop".to_string(),
                CoverageEntry {
                    percent: Some(85.0),
                    alert_id: None,
                },
            ),
            (
                "k-rec".to_string(),
                CoverageEntry {
                    percent: Some(60.0),
                    alert_id: Some("a-3".into()),
                },
            ),
        ]);
        let off = decide_coverage(&[("k-off".into(), Some(40.0))], &prev, Some(70.0), false);
        assert_eq!(off.resolve.len(), 1);
        assert_eq!(off.resolve[0].2, Resolution::TurnedOff);

        let mixed = decide_coverage(
            &[
                ("k-end".into(), None),
                ("k-drop".into(), Some(62.0)),
                ("k-rec".into(), Some(82.0)),
            ],
            &prev,
            Some(75.0),
            true,
        );
        assert_eq!(mixed.raise.len(), 1);
        assert_eq!(mixed.raise[0].0, "k-drop");
        assert_eq!(mixed.resolve.len(), 2);

        // commitment_run_result ok & err
        let ok_res = commitment_run_result(&CommitmentRunReport {
            projects: 2,
            written: 4,
            left_for_later: 0,
            failed: Vec::new(),
        })
        .map_err(|e| format!("{e:?}"))?;
        assert_eq!(ok_res.records_processed, 2);
        let err_res = commitment_run_result(&CommitmentRunReport {
            projects: 1,
            written: 0,
            left_for_later: 1,
            failed: vec![(Uuid::nil(), "db timeout".into())],
        });
        assert!(err_res.is_err());
        Ok(())
    }

    #[test]
    fn coverage_push_commitment_states_resolutions_and_summaries() -> TestResult {
        for (raw, expected) in [
            (Some("queued"), CommitmentState::Queued),
            (Some("pending"), CommitmentState::Pending),
            (Some("expired"), CommitmentState::Expired),
            (Some("retired"), CommitmentState::Retired),
            (Some("active"), CommitmentState::Active),
            (None, CommitmentState::Active),
        ] {
            let st = CommitmentState::read(raw);
            assert_eq!(st, expected);
            assert!(!st.as_str().is_empty());
        }
        for res in [
            Resolution::Superseded,
            Resolution::Ended,
            Resolution::Renewed,
            Resolution::Gone,
            Resolution::Recovered,
            Resolution::TurnedOff,
        ] {
            assert!(!res.words().is_empty());
        }

        let now = at(2026, 11, 20)?;
        let prev = CommitmentAlertState {
            expiry_thresholds: vec![30.0],
            expiry_alert_id: Some("e1".to_string()),
            under_use_alert_id: Some("u1".to_string()),
        };
        // !is_listed -> Resolution::Gone
        let mut gone = facts(now + Duration::days(20));
        gone.is_listed = false;
        let gone_dec = decide_commitment(&gone, &prev, &settings(), now);
        assert_eq!(gone_dec.resolve.len(), 2);
        assert_eq!(gone_dec.resolve[0].1, Resolution::Gone);

        // state != Active (Queued) -> early return no changes
        let mut queued = facts(now + Duration::days(20));
        queued.state = CommitmentState::Queued;
        let q_dec = decide_commitment(&queued, &prev, &settings(), now);
        assert!(q_dec.resolve.is_empty());

        // utilization_threshold None -> resolves under_use with TurnedOff
        let mut no_util = settings();
        no_util.utilization_threshold = None;
        let no_util_dec =
            decide_commitment(&facts(now + Duration::days(200)), &prev, &no_util, now);
        assert_eq!(
            no_util_dec.resolve,
            vec![("u1".to_string(), Resolution::TurnedOff)]
        );

        // read_coverage_state ignores non-object entries and non-object root
        assert!(read_coverage_state(None).is_empty());
        let cov_state = read_coverage_state(Some(&json!({
            "coverage": {
                "bad": "not-obj",
                "good": {"percent": null, "alertId": "a1"}
            }
        })));
        assert_eq!(cov_state.len(), 1);

        // Commitment describe_expiry today / 1 day / no figures; describe_under_use without figures; has_queued_renewal no ends_at
        let c = Commitment {
            provider: Some("gcp".to_string()),
            kind: Some("committed-use-discounts".to_string()),
            commitment_id: Some("cud-1".to_string()),
            utilization_percent: Some(61.5),
            ..Commitment::default()
        };
        assert!(c.describe_expiry("acc", 0).title.contains("today"));
        assert!(c.describe_expiry("acc", 1).title.contains("in 1 day"));
        assert!(c
            .describe_under_use("acc", 50.0, 80.0)
            .description
            .contains("50%"));
        assert!(!has_queued_renewal(&c, &[]));

        // read_commitments_summary & coverage_percent
        assert!(read_commitments_summary(None).is_none());
        assert!(read_commitments_summary(Some(&json!({"state": "unknown"}))).is_none());
        assert!(read_commitments_summary(Some(
            &json!({"state": "reading", "commitments": {"state": "failed"}})
        ))
        .is_none());
        let (curr, kinds) = read_commitments_summary(Some(&json!({
            "state": "reading",
            "commitments": {
                "state": "reading",
                "currency": "",
                "kinds": [
                    {"kind": "unknown-kind", "coveredSpend": 10, "onDemandSpend": 10},
                    {"kind": "savings-plans", "coveredSpend": 60, "onDemandSpend": 40},
                    {"kind": "reservations", "coveredSpend": "NaN", "onDemandSpend": 0}
                ]
            }
        })))
        .ok_or("summary")?;
        assert_eq!(curr, "USD");
        assert_eq!(kinds.len(), 2);
        assert_eq!(coverage_percent(&kinds[0]), Some(60.0));
        assert_eq!(coverage_percent(&kinds[1]), None);
        Ok(())
    }

    #[tokio::test]
    async fn coverage_push_commitment_evaluator_pg_paths() -> TestResult {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        ou_jobs::PgJobQueue::new(pool.clone())
            .ensure_schema()
            .await?;
        let mut cfg = PgServiceConfig::default();
        let hook_deps = ou_model_hooks::ModelHookDeps::default().with_postgres(pool.clone());
        ou_model_hooks::register_model_hooks(&mut cfg.hooks, &hook_deps)?;
        ou_domain_incidents::hooks::register_model_hooks(
            &mut cfg.hooks,
            &ou_domain_incidents::hooks::IncidentsHookDeps::default().with_postgres(pool.clone()),
        )?;
        let service = PgService::new(Arc::new(SqlxPgExecutor::new(pool.clone(), None)), cfg);
        let deps = ExecutorDeps::new(
            pool.clone(),
            Arc::new(service),
            Arc::new(LocalCacheBackend::new(64)),
        );

        let project_id = Uuid::new_v4();
        let project_no_sev = Uuid::new_v4();
        let severity_id = Uuid::new_v4();
        let created_state_id = Uuid::new_v4();
        let resolved_state_id = Uuid::new_v4();
        let account_id = Uuid::new_v4();
        let commitment_id = Uuid::new_v4();
        let stable_commitment_id = Uuid::new_v4();

        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version")
               VALUES ($1, 'CommProj', $2, 1), ($3, 'NoSevProj', $4, 1)"#,
        )
        .bind(project_id)
        .bind(format!("comm-proj-{project_id}"))
        .bind(project_no_sev)
        .bind(format!("no-sev-{project_no_sev}"))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "AlertSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version")
               VALUES ($1, $2, 'High', $3, '#ff0000', 1, 1)"#,
        )
        .bind(severity_id)
        .bind(project_id)
        .bind(format!("high-{severity_id}"))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "AlertState" ("_id", "projectId", "name", "color", "order", "isCreatedState", "isResolvedState", "version")
               VALUES ($1, $2, 'Created', '#ff0000', 1, TRUE, FALSE, 1),
                      ($3, $2, 'Resolved', '#00ff00', 2, FALSE, TRUE, 1)"#,
        )
        .bind(created_state_id)
        .bind(project_id)
        .bind(resolved_state_id)
        .execute(&pool)
        .await?;

        // Create default configuration via configuration_of for project_no_sev
        let cfg_auto = configuration_of(&deps, project_no_sev).await?;
        assert!(cfg_auto.settings.is_enabled);

        // Insert CloudCostSetting for project_id with coverage threshold and previous coverage above threshold
        let cov_key = format!("{account_id}|savings-plans");
        let prev_cov_state = json!({
            "coverage": {
                cov_key: {"percent": 80.0}
            }
        });
        sqlx::query(
            r#"INSERT INTO "CloudCostSetting" ("_id", "projectId", "isCommitmentAlertsEnabled", "commitmentExpiryAlertDays", "commitmentUtilizationThreshold", "commitmentCoverageThreshold", "commitmentAlertSeverityId", "commitmentAlertState", "version")
               VALUES ($1, $2, TRUE, '90,30,7', 80, 60, $3, $4, 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(severity_id)
        .bind(&prev_cov_state)
        .execute(&pool)
        .await?;

        let savings_summary = json!({
            "state": "reading",
            "commitments": {
                "state": "reading",
                "currency": "USD",
                "kinds": [
                    {"kind": "savings-plans", "coveredSpend": 30.0, "onDemandSpend": 70.0}
                ]
            }
        });
        sqlx::query(
            r#"INSERT INTO "CloudAccount" ("_id", "projectId", "name", "provider", "accountId", "savingsSummary", "version")
               VALUES ($1, $2, 'MainAWS', 'aws', '111122223333', $3, 1)"#,
        )
        .bind(account_id)
        .bind(project_id)
        .bind(&savings_summary)
        .execute(&pool)
        .await?;

        let now = Utc::now();
        // Expiring + under-used commitment
        sqlx::query(
            r#"INSERT INTO "CloudCommitment" ("_id", "projectId", "cloudAccountId", "provider", "kind", "commitmentId", "name", "state", "startsAt", "endsAt", "currency", "weekUtilizationPercent", "version")
               VALUES ($1, $2, $3, 'aws', 'savings-plans', 'sp-1', 'ComputeSP', 'active', $4, $5, 'USD', 40.0, 1),
                      ($6, $2, $3, 'aws', 'reservations', 'ri-2', 'StableRI', 'active', $4, $7, 'USD', 95.0, 1)"#,
        )
        .bind(commitment_id)
        .bind(project_id)
        .bind(account_id)
        .bind(now - Duration::days(20))
        .bind(now + Duration::days(10))
        .bind(stable_commitment_id)
        .bind(now + Duration::days(200))
        .execute(&pool)
        .await?;

        // Also add an expiring commitment in project_no_sev to hit "no alert severity" branch
        let acc_no_sev = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "CloudAccount" ("_id", "projectId", "name", "provider", "accountId", "version")
               VALUES ($1, $2, 'NoSevAWS', 'aws', '999988887777', 1)"#,
        )
        .bind(acc_no_sev)
        .bind(project_no_sev)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "CloudCommitment" ("_id", "projectId", "cloudAccountId", "provider", "kind", "commitmentId", "name", "state", "startsAt", "endsAt", "currency", "weekUtilizationPercent", "version")
               VALUES ($1, $2, $3, 'aws', 'savings-plans', 'sp-nosev', 'NoSevSP', 'active', $4, $5, 'USD', 30.0, 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_no_sev)
        .bind(acc_no_sev)
        .bind(now - Duration::days(20))
        .bind(now + Duration::days(5))
        .execute(&pool)
        .await?;

        let evaluator = CommitmentEvaluator::new(&deps);
        let written = evaluator.evaluate_project(project_id, now).await?;
        assert_eq!(written, 1);
        // Second evaluation is a no-op (state unchanged)
        let written2 = evaluator.evaluate_project(project_id, now).await?;
        assert_eq!(written2, 0);
        // resolve_gone with an invalid + valid UUID
        evaluator
            .resolve_gone(
                project_id,
                &["not-uuid".to_string(), Uuid::new_v4().to_string()],
            )
            .await;

        // evaluate_all_commitments (normal + expired deadline) + executor
        let ctx_ok = WorkerJobContext::new(
            EVALUATE_COMMITMENTS_JOB,
            QueueName::Worker,
            json!({}),
            JobDeadline::with_timeout(std::time::Duration::from_secs(60)),
        );
        let report = evaluate_all_commitments(&deps, &ctx_ok).await?;
        assert!(report.projects >= 2);

        let exp_deadline = JobDeadline::with_timeout(std::time::Duration::from_secs(1));
        exp_deadline.end(ou_workers::execution::DeadlineReason::Timeout(
            "expired".to_string(),
        ));
        let ctx_exp = WorkerJobContext::new(
            EVALUATE_COMMITMENTS_JOB,
            QueueName::Worker,
            json!({}),
            exp_deadline,
        );
        let exp_report = evaluate_all_commitments(&deps, &ctx_exp).await?;
        assert!(exp_report.left_for_later >= 1);

        let mut reg = DomainExecutorRegistry::ported_only();
        register_executors(&mut reg, &deps);
        let exec = EvaluateCommitmentsExecutor { deps: deps.clone() };
        let spec = find_job_spec(EVALUATE_COMMITMENTS_JOB, false).ok_or("spec")?;
        assert!(exec.execute(spec, &ctx_ok).await.is_ok());
        Ok(())
    }
}
