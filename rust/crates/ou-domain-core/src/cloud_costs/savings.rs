//! The ways to spend less a connection's cloud recommends, read once a day within the
//! connection's read (`CloudConnectionLanes.runSavings`), after its costs:
//!
//! - each cloud's recommender is read for the accounts the connection reaches - AWS Cost
//!   Optimization Hub ([`super::aws_savings`]), Azure Advisor ([`super::azure_savings`]) and
//!   Google Cloud's Recommender ([`super::gcp_savings`]);
//! - what it says is kept in step ([`write_savings`], `CloudSavingsWriter`): one
//!   `CloudCostRecommendation` row per recommendation, found by the recommender's own id -
//!   created, brought up to date, or removed once the recommender no longer makes it - and only
//!   for the accounts read: one that could not be read keeps what it has;
//! - each account read gets its summary (`CloudAccount.savingsSummary`): how many there are,
//!   what they save a month together and by kind, or why none could be read - and what its
//!   commitments cover and how much of them is used ([`super::commitments`]), or, when they
//!   could not be read this time, what was read before, said to be out of date.
//!
//! A refused credential fails the connection's read; any other failure is a warning, and the
//! savings are read again within the hour.

use super::accounts::{load_account_rows, AccountRow};
use super::commitment_inventory::{write_commitments, CommitmentInventoryRead};
use super::lane::{CostLane, CLOUD_COSTS_RETRY_MINUTES};
use super::records::{AccountOutcome, CostState, ReadBudget, CLOUD_COST_DEFAULT_CURRENCY};
use super::right_sizing::{RightSizingRun, CLOUD_RIGHT_SIZING_RESOURCES_PER_PAGE};
use super::summary::iso;
use super::{aws_savings, azure_savings, gcp_savings};
use crate::cloud_budgets::commitments::CommitmentEvaluator;
use crate::cloud_budgets::words::round_cost;
use crate::cloud_savings::cloud::{CloudError, FailureKind};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_model_hooks::js;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant};
use uuid::Uuid;

/// What reading the ways to spend less may take each time it is due
/// (`CLOUD_SAVINGS_MAX_REQUESTS`, `CLOUD_SAVINGS_MAX_DURATION_MS`).
pub const CLOUD_SAVINGS_MAX_REQUESTS: u32 = 300;
/// How long one read of the ways to spend less may take.
pub const CLOUD_SAVINGS_MAX_DURATION: Duration = Duration::from_secs(120);
/// How often they are read (`CLOUD_SAVINGS_INTERVAL_MS`).
pub const CLOUD_SAVINGS_INTERVAL_HOURS: i64 = 24;
/// At most this many recommendations are kept per account (`CLOUD_SAVINGS_MAX_PER_ACCOUNT`).
pub const CLOUD_SAVINGS_MAX_PER_ACCOUNT: usize = 500;
/// The most rows one query reads (`LIMIT_MAX`).
const LIMIT_MAX: i64 = 10_000;
/// `ColumnLength.LongText`.
const LONG_TEXT: usize = 500;
/// `ColumnLength.ShortText`.
const SHORT_TEXT: usize = 100;

/// The recommenders a cloud's ways to spend less come from, by their names
/// (`CLOUD_SAVINGS_SOURCE_*`).
pub const SAVINGS_SOURCE_AWS: &str = "AWS Cost Optimization Hub";
/// Azure's.
pub const SAVINGS_SOURCE_AZURE: &str = "Azure Advisor";
/// Google Cloud's.
pub const SAVINGS_SOURCE_GCP: &str = "Google Cloud Recommender";
/// OneUptime's own right-sizing, kept beside them: never the recommenders' to remove
/// (`CLOUD_SAVINGS_SOURCE_ONEUPTIME`).
pub const SAVINGS_SOURCE_ONEUPTIME: &str = "OneUptime";

/// The state key of the last resource OneUptime's own right-sizing came to, when its time was over
/// before the end: the next one goes on behind it.
const RIGHT_SIZED_UP_TO: &str = "rightSizedUpTo";

/// `Could not read the ways to spend less: ...`
const COULD_NOT_READ: &str = "Could not read the ways to spend less: ";
/// `Could not keep the ways to spend less: ...`
const COULD_NOT_KEEP: &str = "Could not keep the ways to spend less: ";

/// What a recommendation asks, as one kind each of the recommenders' actions falls in
/// (`CloudSavingKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SavingKind {
    /// A smaller or cheaper size, type or tier.
    Rightsize,
    /// Stop or delete something idle or unused.
    Idle,
    /// Move to a newer or cheaper generation.
    Upgrade,
    /// Commit to use: Savings Plans, Reserved Instances, committed use.
    Commitment,
    /// Anything else.
    Other,
}

impl SavingKind {
    /// How a row and a summary write it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rightsize => "rightsize",
            Self::Idle => "idle",
            Self::Upgrade => "upgrade",
            Self::Commitment => "commitment",
            Self::Other => "other",
        }
    }

    /// A stored kind, read back (`isCloudSavingKind`).
    pub fn read(text: &str) -> Option<Self> {
        match text {
            "rightsize" => Some(Self::Rightsize),
            "idle" => Some(Self::Idle),
            "upgrade" => Some(Self::Upgrade),
            "commitment" => Some(Self::Commitment),
            "other" => Some(Self::Other),
            _ => None,
        }
    }
}

/// What a "commit to use" recommendation would buy - its term, payment option, amount and
/// fees - where the recommender says (`CloudCommitmentRecommendationDetails`).
#[derive(Debug, Clone, PartialEq)]
pub struct CommitmentDetails {
    /// The term, in months.
    pub term_months: Option<f64>,
    /// `all-upfront`, `partial-upfront` or `no-upfront`.
    pub payment_option: Option<&'static str>,
    /// A Savings Plan's commitment an hour.
    pub hourly_commitment: Option<f64>,
    /// How many reservations.
    pub quantity: Option<f64>,
    /// What it covers: an instance type or family, or the plan's kind.
    pub configuration: String,
    /// Paid up front.
    pub upfront_cost: Option<f64>,
    /// Paid each month.
    pub monthly_recurring_cost: Option<f64>,
    /// What it costs a month, all told.
    pub monthly_cost: Option<f64>,
}

impl CommitmentDetails {
    /// As the row's `commitmentDetails` keeps it.
    pub fn to_json(&self) -> Value {
        let number = |value: Option<f64>| value.map_or(Value::Null, js::number_value);
        json!({
            "termMonths": number(self.term_months),
            "paymentOption": self.payment_option.map_or(Value::Null, Value::from),
            "hourlyCommitment": number(self.hourly_commitment),
            "quantity": number(self.quantity),
            "configuration": self.configuration,
            "upfrontCost": number(self.upfront_cost),
            "monthlyRecurringCost": number(self.monthly_recurring_cost),
            "monthlyCost": number(self.monthly_cost),
        })
    }
}

/// One recommendation as a recommender said it (`CloudSavingRecord`).
#[derive(Debug, Clone, PartialEq)]
pub struct SavingRecord {
    /// The recommender's own id: one row per recommendation, kept across reads.
    pub recommendation_id: String,
    /// The account it is about, as its cloud names it.
    pub account_id: String,
    /// Its Region, or "".
    pub region: String,
    /// The resource it is about, as its cloud names it; "" when none.
    pub resource_id: String,
    /// What kind of resource.
    pub resource_type: String,
    /// The resource's name.
    pub resource_name: String,
    /// What it asks.
    pub kind: SavingKind,
    /// What to do, in the recommender's words.
    pub action: String,
    /// The resource's configuration now.
    pub current_configuration: String,
    /// What it should be.
    pub recommended_configuration: String,
    /// What it saves a month.
    pub monthly_savings: f64,
    /// What the resource costs a month now, when the recommender says.
    pub monthly_cost: Option<f64>,
    /// The currency of both.
    pub currency: String,
    /// How much work it is, in the recommender's words; "" when not said.
    pub effort: String,
    /// Which recommender said it.
    pub source: &'static str,
    /// What a "commit to use" recommendation would buy.
    pub commitment_details: Option<CommitmentDetails>,
}

/// What a connector's read of the ways to spend less brought (`CloudSavingsResult`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SavingsRead {
    /// Every recommendation of the accounts read.
    pub recommendations: Vec<SavingRecord>,
    /// Each account's outcome: read, or why not.
    pub accounts: Vec<AccountOutcome>,
    /// What the read could not do, for the connection's list.
    pub warnings: Vec<String>,
    /// Whether it read everything it was asked for.
    pub complete: bool,
    /// What each account's commitments cover, by the account they are read from: an AWS
    /// organization's management account's are every account's ([`super::commitments`]).
    pub commitments: Vec<(String, Map<String, Value>)>,
    /// The accounts' individual commitments themselves, kept as `CloudCommitment` rows so
    /// commitment alerts can be judged against them ([`super::commitment_inventory`]).
    pub commitment_inventory: Option<CommitmentInventoryRead>,
}

/// What the lane did (`CloudSavingsLaneOutcome`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SavingsLaneOutcome {
    /// Whether the ways to spend less were due, and read.
    pub ran: bool,
    /// What the read could not do, for the connection's list.
    pub warnings: Vec<String>,
    /// Recommendations the accounts read now have.
    pub recommendations: usize,
    /// OneUptime right-sizing recommendations kept beside them.
    pub right_sized: usize,
}

/// A text off a cloud's JSON, trimmed; "" for anything else (`readText`).
pub(crate) fn text(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(|text| js::trim(text).to_string())
        .unwrap_or_default()
}

/// An object off a cloud's JSON; an empty one for anything else (`readObject`).
pub(crate) fn object(value: Option<&Value>) -> &Map<String, Value> {
    static EMPTY: std::sync::OnceLock<Map<String, Value>> = std::sync::OnceLock::new();
    value
        .and_then(Value::as_object)
        .unwrap_or_else(|| EMPTY.get_or_init(Map::new))
}

/// An array off a cloud's JSON; an empty one for anything else (`readArray`).
pub(crate) fn array(value: Option<&Value>) -> &[Value] {
    value.and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

/// An amount as a number or as text ("123.4"); 0 for anything that is no number
/// (`readAmount`, `readNumber`).
pub(crate) fn amount(value: Option<&Value>) -> f64 {
    let number = match value {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(f64::NAN),
        other => js::string_to_number(&text(other)),
    };
    if number.is_finite() {
        number
    } else {
        0.0
    }
}

/// `clamp`: trimmed, and at most `length` long.
fn clamp(value: &str, length: usize) -> String {
    js::slice(js::trim(value), length).to_string()
}

/// `getSavingResourceKey`: a resource's id in its cloud, as a recommendation is matched to it.
pub fn saving_resource_key(resource_id: &str) -> String {
    js::trim(resource_id).to_lowercase()
}

/// `Math.round(amount * 100) / 100`.
fn cents(amount: f64) -> f64 {
    js::round(amount * 100.0) / 100.0
}

/// `readCloudCommitmentTermMonths`: a term as months, from a number of years, months or
/// seconds, or the words the clouds write it in; `None` for anything else.
pub fn read_term_months(value: Option<&Value>) -> Option<f64> {
    if let Some(number) = value.and_then(Value::as_f64) {
        if number.is_finite() && number > 0.0 {
            if number >= 24.0 * 60.0 * 60.0 {
                let months = js::round(number / (365.0 * 24.0 * 60.0 * 60.0)) * 12.0;
                return (months != 0.0).then_some(months);
            }
            return Some(if number <= 10.0 {
                number * 12.0
            } else {
                js::round(number)
            });
        }
    }
    let text = value
        .and_then(Value::as_str)
        .map(|text| js::trim(text).to_uppercase())
        .unwrap_or_default();
    if text.is_empty() {
        return None;
    }
    let squeezed: String = text.chars().filter(|c| !js::is_space(*c)).collect();
    let word = match squeezed.as_str() {
        "TWELVE_MONTH" | "ONEYEAR" | "ONE_YEAR" | "P1Y" => Some(12.0),
        "THIRTY_SIX_MONTH" | "THREEYEARS" | "THREE_YEARS" | "THREEYEAR" | "P3Y" => Some(36.0),
        "FIVEYEARS" | "P5Y" => Some(60.0),
        "P1M" => Some(1.0),
        _ => None,
    };
    if word.is_some() {
        return word;
    }
    read_term_text(&text)
}

/// The rest of `readCloudCommitmentTermMonths`: a number of years, with or without the word
/// (`/^(\d+(?:\.\d+)?)\s*(?:Y|YR|YRS|YEAR|YEARS)?$/`), ten at most.
fn read_term_text(text: &str) -> Option<f64> {
    let whole = text
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len());
    if whole == 0 {
        return None;
    }
    let mut end = whole;
    if let Some(after_dot) = text[whole..].strip_prefix('.') {
        let fraction = after_dot
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(after_dot.len());
        if fraction > 0 {
            end = whole + 1 + fraction;
        }
    }
    let unit = text[end..].trim_start_matches(js::is_space);
    if !matches!(unit, "" | "Y" | "YR" | "YRS" | "YEAR" | "YEARS") {
        return None;
    }
    let years: f64 = text[..end].parse().ok()?;
    (years > 0.0 && years <= 10.0).then(|| js::round(years * 12.0))
}

/// `readCloudCommitmentPaymentOption`: how a commitment is paid, from the words the clouds
/// write it in.
pub fn read_payment_option(value: Option<&Value>) -> Option<&'static str> {
    let raw = value.and_then(Value::as_str).unwrap_or_default();
    if matches!(raw, "all-upfront" | "partial-upfront" | "no-upfront") {
        return match raw {
            "all-upfront" => Some("all-upfront"),
            "partial-upfront" => Some("partial-upfront"),
            _ => Some("no-upfront"),
        };
    }
    let letters: String = raw
        .to_lowercase()
        .chars()
        .filter(char::is_ascii_lowercase)
        .collect();
    match letters.as_str() {
        "allupfront" | "upfront" => Some("all-upfront"),
        "partialupfront" => Some("partial-upfront"),
        "noupfront" | "monthly" | "pm" => Some("no-upfront"),
        _ => None,
    }
}

// ---------------------------------------------------------------------------------------------
// Each account's summary
// ---------------------------------------------------------------------------------------------

/// A recommendation as an account's summary counts it.
#[derive(Debug, Clone, PartialEq)]
pub struct KeptSaving {
    /// What it saves a month.
    pub monthly_savings: f64,
    /// In what currency.
    pub currency: String,
    /// What it asks, as the row says it.
    pub kind: String,
}

/// `getMostCommonCloudCurrency`: the currency most are in; of two as common, the
/// alphabetically first; US dollars with none.
fn most_common_currency(counts: &BTreeMap<String, u64>) -> String {
    counts
        .iter()
        .max_by(|a, b| a.1.cmp(b.1).then_with(|| b.0.cmp(a.0)))
        .map_or_else(
            || CLOUD_COST_DEFAULT_CURRENCY.to_string(),
            |(currency, _)| currency.clone(),
        )
}

fn currency_of(currency: &str) -> String {
    if currency.is_empty() {
        CLOUD_COST_DEFAULT_CURRENCY.to_string()
    } else {
        currency.to_uppercase()
    }
}

/// `summarizeCloudAccountSavings`: an account's summary from the recommendations kept for it -
/// how many, and what those in the currency most of them are in save together, and by kind.
pub fn summarize_account_savings(savings: &[KeptSaving], now: DateTime<Utc>) -> Map<String, Value> {
    let mut by_currency: BTreeMap<String, u64> = BTreeMap::new();
    for saving in savings {
        *by_currency
            .entry(currency_of(&saving.currency))
            .or_default() += 1;
    }
    let currency = most_common_currency(&by_currency);
    let mut by_kind: Vec<(SavingKind, u64, f64)> = Vec::new();
    let mut monthly_savings = 0.0;
    for saving in savings {
        let kind = SavingKind::read(&saving.kind).unwrap_or(SavingKind::Other);
        let amount = if currency_of(&saving.currency) == currency {
            let figure = saving.monthly_savings;
            if figure.is_finite() {
                figure.max(0.0)
            } else {
                0.0
            }
        } else {
            0.0
        };
        match by_kind.iter_mut().find(|(seen, _, _)| *seen == kind) {
            Some(entry) => {
                entry.1 += 1;
                entry.2 = round_cost(entry.2 + amount);
            }
            None => by_kind.push((kind, 1, round_cost(amount))),
        }
        monthly_savings += amount;
    }
    let by_kind: Map<String, Value> = by_kind
        .into_iter()
        .map(|(kind, count, saved)| {
            (
                kind.as_str().to_string(),
                json!({ "count": count, "monthlySavings": js::number_value(saved) }),
            )
        })
        .collect();
    let mut summary = Map::new();
    summary.insert("state".to_string(), json!(CostState::Reading.as_str()));
    summary.insert("count".to_string(), json!(savings.len()));
    summary.insert(
        "monthlySavings".to_string(),
        js::number_value(round_cost(monthly_savings)),
    );
    summary.insert("byKind".to_string(), Value::Object(by_kind));
    summary.insert("currency".to_string(), json!(currency));
    summary.insert("readAt".to_string(), json!(iso(now)));
    summary
}

/// `readCloudCommitmentSummary`: a commitments summary as it is kept, read back; `None` when
/// there is none or it is malformed.
pub fn read_commitment_summary(value: Option<&Value>) -> Option<Map<String, Value>> {
    let record = value.and_then(Value::as_object)?;
    let state = record.get("state").and_then(Value::as_str)?;
    if state.is_empty() {
        return None;
    }
    let kinds: Vec<Value> = record
        .get("kinds")
        .and_then(Value::as_array)
        .map(|kinds| kinds.iter().filter_map(read_kind_figures).collect())
        .unwrap_or_default();
    let days = js::round(js_amount(record.get("days")));
    let mut summary = Map::new();
    summary.insert("state".to_string(), json!(state));
    if let Some(message) = record
        .get("message")
        .and_then(Value::as_str)
        .filter(|message| !message.is_empty())
    {
        summary.insert("message".to_string(), json!(message));
    }
    summary.insert(
        "currency".to_string(),
        json!(record
            .get("currency")
            .and_then(Value::as_str)
            .filter(|currency| !currency.is_empty())
            .map_or_else(|| "USD".to_string(), str::to_uppercase)),
    );
    summary.insert(
        "days".to_string(),
        js::number_value(if days > 0.0 {
            days
        } else {
            super::commitments::CLOUD_COMMITMENT_WINDOW_DAYS as f64
        }),
    );
    if record.get("isOrganization") == Some(&Value::Bool(true)) {
        summary.insert("isOrganization".to_string(), Value::Bool(true));
    }
    summary.insert("kinds".to_string(), Value::Array(kinds));
    if let Some(inventory) = record.get("inventory").and_then(Value::as_object) {
        if let Some(state) = inventory
            .get("state")
            .and_then(Value::as_str)
            .filter(|state| !state.is_empty())
        {
            let mut kept = Map::new();
            kept.insert("state".to_string(), json!(state));
            if let Some(message) = inventory
                .get("message")
                .and_then(Value::as_str)
                .filter(|message| !message.is_empty())
            {
                kept.insert("message".to_string(), json!(message));
            }
            summary.insert("inventory".to_string(), Value::Object(kept));
        }
    }
    summary.insert(
        "readAt".to_string(),
        json!(record
            .get("readAt")
            .and_then(Value::as_str)
            .unwrap_or_default()),
    );
    Some(summary)
}

/// The kinds of commitment (`CloudCommitmentKind`).
const COMMITMENT_KINDS: [&str; 3] = ["savings-plans", "reservations", "committed-use-discounts"];

/// `Number(value)`, finite or 0 (`CloudCommitments.readAmount`).
fn js_amount(value: Option<&Value>) -> f64 {
    let number = value.map_or(f64::NAN, js::to_number);
    if number.is_finite() {
        number
    } else {
        0.0
    }
}

/// `Number(value)`, finite, or `None` for nothing (`readOptionalAmount`).
fn js_optional_amount(value: Option<&Value>) -> Option<f64> {
    match value {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) if text.is_empty() => None,
        Some(value) => Some(js::to_number(value)).filter(|number| number.is_finite()),
    }
}

/// `readKindFigures`: one kind's figures as they are kept; `None` for anything else.
fn read_kind_figures(value: &Value) -> Option<Value> {
    let record = value.as_object()?;
    let kind = record.get("kind").and_then(Value::as_str)?;
    if !COMMITMENT_KINDS.contains(&kind) {
        return None;
    }
    let optional =
        |key: &str| js_optional_amount(record.get(key)).map_or(Value::Null, js::number_value);
    Some(json!({
        "kind": kind,
        "coveredSpend": js::number_value(js_amount(record.get("coveredSpend")).max(0.0)),
        "onDemandSpend": js::number_value(js_amount(record.get("onDemandSpend")).max(0.0)),
        "commitmentSpend": optional("commitmentSpend"),
        "unusedSpend": optional("unusedSpend"),
    }))
}

/// `readCloudAccountSavingsSummary(...).commitments`: the commitments a stored savings summary
/// keeps, in one of the states; `None` when the summary is none or malformed.
pub fn stored_commitments(summary: Option<&Value>) -> Option<Map<String, Value>> {
    let record = summary.and_then(Value::as_object)?;
    let state = record.get("state").and_then(Value::as_str)?;
    CostState::read(state)?;
    let commitments = read_commitment_summary(record.get("commitments"))?;
    let state = commitments.get("state").and_then(Value::as_str)?;
    CostState::read(state)?;
    Some(commitments)
}

/// `keepCommitments`: the commitments an account's summary keeps - what this read found when
/// it read them, or found none before; else what it kept before, said to be out of date.
pub fn keep_commitments(
    read: Option<&Map<String, Value>>,
    previous: Option<Map<String, Value>>,
) -> Option<Map<String, Value>> {
    let Some(read) = read else {
        return previous;
    };
    let previous_kinds = previous
        .as_ref()
        .and_then(|previous| previous.get("kinds"))
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let reading = read.get("state").and_then(Value::as_str) == Some(CostState::Reading.as_str());
    match previous {
        Some(mut previous) if !reading && previous_kinds > 0 => {
            previous.insert(
                "state".to_string(),
                read.get("state").cloned().unwrap_or(Value::Null),
            );
            match read.get("message") {
                Some(message) => {
                    previous.insert("message".to_string(), message.clone());
                }
                None => {
                    previous.remove("message");
                }
            }
            Some(previous)
        }
        _ => Some(read.clone()),
    }
}

// ---------------------------------------------------------------------------------------------
// The recommendations, kept in step
// ---------------------------------------------------------------------------------------------

/// What a write did (`CloudSavingsWriteResult`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SavingsWrite {
    /// Rows made.
    pub created: usize,
    /// Rows brought up to date.
    pub updated: usize,
    /// Rows the recommender no longer says, removed.
    pub removed: u64,
}

/// `CloudSavingsWriter.write`: each account read's recommendations kept in step - a new one
/// created, one read again brought up to date, and one the recommender no longer makes removed
/// for good (one read again whose row could not be brought up to date is kept). Only the accounts read are kept so, at most
/// [`CLOUD_SAVINGS_MAX_PER_ACCOUNT`] each, the largest savings first. Each row is linked to
/// the resource it is about when OneUptime holds it. OneUptime's own right-sizing is never
/// removed here.
pub async fn write_savings(
    pool: &PgPool,
    project_id: Uuid,
    provider: &str,
    account_rows: &HashMap<String, Uuid>,
    accounts_read: &HashSet<String>,
    recommendations: &[SavingRecord],
    now: DateTime<Utc>,
) -> Result<SavingsWrite, sqlx::Error> {
    let mut result = SavingsWrite::default();
    let mut cloud_account_ids: Vec<Uuid> = accounts_read
        .iter()
        .filter_map(|account| account_rows.get(account).copied())
        .collect();
    cloud_account_ids.sort();
    cloud_account_ids.dedup();
    if cloud_account_ids.is_empty() {
        return Ok(result);
    }

    // The resources the recommendations may be about, by their key.
    let resources = sqlx::query(
        r#"SELECT "_id", "providerResourceId" FROM "CloudResource"
           WHERE "projectId" = $1 AND "cloudProvider" = $2 AND "isArchived" = FALSE
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC, "_id" ASC
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(provider)
    .bind(LIMIT_MAX)
    .fetch_all(pool)
    .await?;
    let mut resource_ids: HashMap<String, Uuid> = HashMap::new();
    for row in resources {
        let provider_resource_id: Option<String> = row.try_get("providerResourceId")?;
        if let Some(provider_resource_id) = provider_resource_id.filter(|id| !id.is_empty()) {
            resource_ids.insert(
                saving_resource_key(&provider_resource_id),
                row.try_get("_id")?,
            );
        }
    }

    let existing = sqlx::query(
        r#"SELECT "_id", "recommendationId" FROM "CloudCostRecommendation"
           WHERE "projectId" = $1 AND "cloudAccountId" = ANY($2) AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC, "_id" ASC
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(&cloud_account_ids)
    .bind(LIMIT_MAX)
    .fetch_all(pool)
    .await?;
    let mut existing_by_recommendation: HashMap<String, Uuid> = HashMap::new();
    for row in existing {
        let recommendation_id: Option<String> = row.try_get("recommendationId")?;
        if let Some(recommendation_id) = recommendation_id.filter(|id| !id.is_empty()) {
            existing_by_recommendation.insert(recommendation_id, row.try_get("_id")?);
        }
    }

    // Per account, the largest savings first, at most the cap.
    let mut ordered: Vec<&SavingRecord> = recommendations.iter().collect();
    ordered.sort_by(|a, b| {
        b.monthly_savings
            .partial_cmp(&a.monthly_savings)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut per_account: HashMap<String, usize> = HashMap::new();
    let mut kept: Vec<&SavingRecord> = Vec::new();
    for record in ordered {
        let account_key = js::trim(&record.account_id).to_lowercase();
        if !accounts_read.contains(&account_key)
            || !account_rows.contains_key(&account_key)
            || record.recommendation_id.is_empty()
        {
            continue;
        }
        let count = per_account.entry(account_key).or_default();
        if *count >= CLOUD_SAVINGS_MAX_PER_ACCOUNT {
            continue;
        }
        *count += 1;
        kept.push(record);
    }

    // The rows of recommendations read again that could not be brought up to date: the
    // recommender still makes them, so they are not removed with the ones it no longer makes.
    // (Node's writer removed them: their `lastSeenAt` stayed old.)
    let mut still_made: Vec<Uuid> = Vec::new();
    for record in kept {
        let account_key = js::trim(&record.account_id).to_lowercase();
        let Some(cloud_account_id) = account_rows.get(&account_key).copied() else {
            continue;
        };
        let recommendation_id = clamp(&record.recommendation_id, LONG_TEXT);
        let cloud_resource_id = (!record.resource_id.is_empty())
            .then(|| {
                resource_ids
                    .get(&saving_resource_key(&record.resource_id))
                    .copied()
            })
            .flatten();
        let action = clamp(&record.action, LONG_TEXT);
        let currency = if record.currency.is_empty() {
            "USD"
        } else {
            record.currency.as_str()
        };
        let monthly_cost = record
            .monthly_cost
            .filter(|cost| cost.is_finite())
            .map(cents);
        let fields = RowFields {
            cloud_account_id,
            region: clamp(&record.region, SHORT_TEXT),
            resource_id: clamp(&record.resource_id, LONG_TEXT),
            resource_type: clamp(&record.resource_type, SHORT_TEXT),
            resource_name: clamp(&record.resource_name, SHORT_TEXT),
            kind: record.kind.as_str(),
            action: if action.is_empty() {
                "Review".to_string()
            } else {
                action
            },
            current_configuration: clamp(&record.current_configuration, LONG_TEXT),
            recommended_configuration: clamp(&record.recommended_configuration, LONG_TEXT),
            monthly_savings: cents(record.monthly_savings).max(0.0),
            monthly_cost,
            currency: clamp(currency, SHORT_TEXT),
            effort: clamp(&record.effort, SHORT_TEXT),
            source: clamp(record.source, SHORT_TEXT),
            cloud_resource_id,
            commitment_details: record
                .commitment_details
                .as_ref()
                .map(CommitmentDetails::to_json),
        };
        let written = match existing_by_recommendation.get(&recommendation_id) {
            Some(existing_id) => match update_row(pool, *existing_id, &fields, now).await {
                Ok(()) => {
                    result.updated += 1;
                    Ok(())
                }
                Err(error) => {
                    still_made.push(*existing_id);
                    Err(error)
                }
            },
            None => insert_row(pool, project_id, provider, &recommendation_id, &fields, now)
                .await
                .map(|()| result.created += 1),
        };
        if let Err(error) = written {
            tracing::error!("Cloud savings: a recommendation could not be kept: {error}");
        }
    }

    // What the recommender no longer says - every row of an account read that this read did
    // not see - removed for good. OneUptime's own right-sizing is not the recommender's.
    result.removed = sqlx::query(
        r#"DELETE FROM "CloudCostRecommendation"
           WHERE "_id" IN (
             SELECT "_id" FROM "CloudCostRecommendation"
             WHERE "projectId" = $1 AND "cloudAccountId" = ANY($2) AND "lastSeenAt" < $3
               AND "source" <> $4 AND "deletedAt" IS NULL AND NOT ("_id" = ANY($6))
             LIMIT $5)"#,
    )
    .bind(project_id)
    .bind(&cloud_account_ids)
    .bind(now)
    .bind(SAVINGS_SOURCE_ONEUPTIME)
    .bind(LIMIT_MAX)
    .bind(&still_made)
    .execute(pool)
    .await?
    .rows_affected();
    Ok(result)
}

/// What a recommendation's row says, as one read keeps it.
struct RowFields {
    cloud_account_id: Uuid,
    region: String,
    resource_id: String,
    resource_type: String,
    resource_name: String,
    kind: &'static str,
    action: String,
    current_configuration: String,
    recommended_configuration: String,
    monthly_savings: f64,
    monthly_cost: Option<f64>,
    currency: String,
    effort: String,
    source: String,
    cloud_resource_id: Option<Uuid>,
    commitment_details: Option<Value>,
}

/// A recommendation read again, brought up to date: what this read did not say of it - its
/// resource, its cost, what it would buy - stays as it was.
async fn update_row(
    pool: &PgPool,
    id: Uuid,
    fields: &RowFields,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "CloudCostRecommendation"
           SET "cloudAccountId" = $2, "region" = $3, "resourceId" = $4, "resourceType" = $5,
               "resourceName" = $6, "kind" = $7, "action" = $8, "currentConfiguration" = $9,
               "recommendedConfiguration" = $10, "monthlySavings" = $11, "currency" = $12,
               "effort" = $13, "source" = $14, "lastSeenAt" = $15,
               "monthlyCost" = COALESCE($16::numeric, "monthlyCost"),
               "cloudResourceId" = COALESCE($17, "cloudResourceId"),
               "commitmentDetails" = COALESCE($18, "commitmentDetails"),
               "version" = "version" + 1, "updatedAt" = $15
           WHERE "_id" = $1"#,
    )
    .bind(id)
    .bind(fields.cloud_account_id)
    .bind(&fields.region)
    .bind(&fields.resource_id)
    .bind(&fields.resource_type)
    .bind(&fields.resource_name)
    .bind(fields.kind)
    .bind(&fields.action)
    .bind(&fields.current_configuration)
    .bind(&fields.recommended_configuration)
    .bind(fields.monthly_savings)
    .bind(&fields.currency)
    .bind(&fields.effort)
    .bind(&fields.source)
    .bind(now)
    .bind(fields.monthly_cost)
    .bind(fields.cloud_resource_id)
    .bind(fields.commitment_details.as_ref())
    .execute(pool)
    .await?;
    Ok(())
}

/// A recommendation not seen before, made.
async fn insert_row(
    pool: &PgPool,
    project_id: Uuid,
    provider: &str,
    recommendation_id: &str,
    fields: &RowFields,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "CloudCostRecommendation"
             ("_id", "createdAt", "updatedAt", "version", "projectId", "provider",
              "recommendationId", "cloudAccountId", "region", "resourceId", "resourceType",
              "resourceName", "kind", "action", "currentConfiguration",
              "recommendedConfiguration", "monthlySavings", "currency", "effort", "source",
              "lastSeenAt", "monthlyCost", "cloudResourceId", "commitmentDetails",
              "createdByActorType")
           VALUES ($1, $2, $2, 1, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16,
                   $17, $18, $2, $19, $20, $21, 'System')"#,
    )
    .bind(Uuid::new_v4())
    .bind(now)
    .bind(project_id)
    .bind(provider)
    .bind(recommendation_id)
    .bind(fields.cloud_account_id)
    .bind(&fields.region)
    .bind(&fields.resource_id)
    .bind(&fields.resource_type)
    .bind(&fields.resource_name)
    .bind(fields.kind)
    .bind(&fields.action)
    .bind(&fields.current_configuration)
    .bind(&fields.recommended_configuration)
    .bind(fields.monthly_savings)
    .bind(&fields.currency)
    .bind(&fields.effort)
    .bind(&fields.source)
    .bind(fields.monthly_cost)
    .bind(fields.cloud_resource_id)
    .bind(fields.commitment_details.as_ref())
    .execute(pool)
    .await?;
    Ok(())
}

/// `CloudSavingsWriter.loadSavingsByAccount`: every way to spend less each account holds now -
/// its recommender's and OneUptime's own right-sizing - by its `CloudAccount` row: what its
/// summary counts.
pub async fn load_savings_by_account(
    pool: &PgPool,
    project_id: Uuid,
    cloud_account_ids: &[Uuid],
) -> Result<HashMap<Uuid, Vec<KeptSaving>>, sqlx::Error> {
    let mut by_account: HashMap<Uuid, Vec<KeptSaving>> = HashMap::new();
    if cloud_account_ids.is_empty() {
        return Ok(by_account);
    }
    let mut after: Option<Uuid> = None;
    loop {
        let rows = sqlx::query(
            r#"SELECT "_id", "cloudAccountId", "monthlySavings"::float8 AS "monthlySavings",
                      "currency", "kind"
               FROM "CloudCostRecommendation"
               WHERE "projectId" = $1 AND "cloudAccountId" = ANY($2) AND "deletedAt" IS NULL
                 AND ($3::uuid IS NULL OR "_id" > $3)
               ORDER BY "_id" ASC
               LIMIT $4"#,
        )
        .bind(project_id)
        .bind(cloud_account_ids)
        .bind(after)
        .bind(LIMIT_MAX)
        .fetch_all(pool)
        .await?;
        let count = rows.len();
        for row in rows {
            after = Some(row.try_get("_id")?);
            let Some(account) = row.try_get::<Option<Uuid>, _>("cloudAccountId")? else {
                continue;
            };
            let currency: Option<String> = row.try_get("currency")?;
            let kind: Option<String> = row.try_get("kind")?;
            by_account.entry(account).or_default().push(KeptSaving {
                monthly_savings: row
                    .try_get::<Option<f64>, _>("monthlySavings")?
                    .filter(|savings| savings.is_finite())
                    .unwrap_or(0.0),
                currency: currency
                    .filter(|currency| !currency.is_empty())
                    .unwrap_or_else(|| "USD".to_string()),
                kind: kind
                    .filter(|kind| !kind.is_empty())
                    .unwrap_or_else(|| SavingKind::Other.as_str().to_string()),
            });
        }
        if i64::try_from(count).unwrap_or(i64::MAX) < LIMIT_MAX {
            return Ok(by_account);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The lane
// ---------------------------------------------------------------------------------------------

fn is_older_than(value: Option<&Value>, age: ChronoDuration, now: DateTime<Utc>) -> bool {
    value
        .and_then(Value::as_str)
        .and_then(|text| DateTime::parse_from_rfc3339(text).ok())
        .is_none_or(|time| now - time.with_timezone(&Utc) >= age)
}

/// `isSavingsDue`: once a day.
pub fn is_savings_due(state: &Map<String, Value>, now: DateTime<Utc>) -> bool {
    is_older_than(
        state.get("savingsReadAt"),
        ChronoDuration::hours(CLOUD_SAVINGS_INTERVAL_HOURS),
        now,
    )
}

/// `retrySoon`: read again within the hour, not a day later.
fn retry_soon(state: &mut Map<String, Value>, now: DateTime<Utc>) {
    let at = now - ChronoDuration::hours(CLOUD_SAVINGS_INTERVAL_HOURS)
        + ChronoDuration::minutes(CLOUD_COSTS_RETRY_MINUTES);
    state.insert("savingsReadAt".to_string(), json!(iso(at)));
}

/// The resources the connection holds, as a recommender that answers per place - a Google
/// Cloud zone - is asked (`loadLinked` + `toKnownResources`): their ids in their cloud, by
/// account.
pub async fn load_known_resources(
    pool: &PgPool,
    project_id: Uuid,
    connection_id: Uuid,
) -> Result<Vec<(String, String)>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "providerResourceId", COALESCE("cloudAccountId", '') AS "cloudAccountId"
           FROM "CloudResource"
           WHERE "projectId" = $1 AND "cloudConnectionId" = $2
             AND "cloudResourceKind" = 'resource' AND "isArchived" = FALSE
             AND "deletedAt" IS NULL AND COALESCE("providerResourceId", '') <> ''
           ORDER BY "_id" ASC"#,
    )
    .bind(project_id)
    .bind(connection_id)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            Ok((
                row.try_get("providerResourceId")?,
                row.try_get("cloudAccountId")?,
            ))
        })
        .collect()
}

/// The connector of the connection's cloud: its read of the ways to spend less.
async fn read_with_connector(
    lane: &CostLane<'_>,
    state: &mut Map<String, Value>,
    known: &[(String, String)],
    now: DateTime<Utc>,
    budget: &ReadBudget,
) -> Result<SavingsRead, CloudError> {
    match lane.settings.provider.as_str() {
        "aws" => aws_savings::read_savings(lane.clouds, lane.settings, state, now, budget).await,
        "azure" => {
            azure_savings::read_savings(lane.clouds, lane.settings, state, now, budget).await
        }
        _ => gcp_savings::read_savings(lane.clouds, lane.settings, state, known, now, budget).await,
    }
}

/// The account rows of the project's accounts of this cloud, by id in it: what a
/// recommendation is kept under.
fn row_ids(rows: &HashMap<String, AccountRow>) -> HashMap<String, Uuid> {
    rows.iter()
        .map(|(key, row)| (key.clone(), row.id))
        .collect()
}

/// `readAccounts`: the accounts read, by id in their cloud (lower case).
fn read_accounts(outcomes: &[AccountOutcome]) -> HashSet<String> {
    outcomes
        .iter()
        .filter(|outcome| outcome.state == CostState::Reading)
        .map(|outcome| js::trim(&outcome.account_id).to_lowercase())
        .collect()
}

/// What was read, kept: the recommendations in step, OneUptime's own right-sizing beside them, in
/// the time `budget` has left, and each account's summary. Returns
/// `(recommender_kept, right_sized_kept)`.
async fn keep_savings(
    lane: &CostLane<'_>,
    state: &mut Map<String, Value>,
    read: &SavingsRead,
    now: DateTime<Utc>,
    budget: &ReadBudget,
) -> Result<(usize, usize), sqlx::Error> {
    let pool = &lane.deps.pool;
    let project_id = lane.settings.project_id;
    let provider = lane.settings.provider.as_str();
    let rows = load_account_rows(pool, project_id, provider).await?;
    let account_row_ids = row_ids(&rows);
    let written = write_savings(
        pool,
        project_id,
        provider,
        &account_row_ids,
        &read_accounts(&read.accounts),
        &read.recommendations,
        now,
    )
    .await?;

    // OneUptime's own right-sizing, from its readings of the CPU and memory of what no
    // recommender speaks for: after the recommender, so a resource it now covers is left to it.
    // Never fails the lane.
    let right_sizing = RightSizingRun {
        pool,
        clickhouse: lane.deps.clickhouse.as_ref(),
        project_id,
        connection_id: lane.settings.connection_id,
        provider,
        account_rows: &account_row_ids,
        now,
        resources_per_page: CLOUD_RIGHT_SIZING_RESOURCES_PER_PAGE,
        after: state
            .get(RIGHT_SIZED_UP_TO)
            .and_then(Value::as_str)
            .and_then(|id| Uuid::parse_str(id).ok()),
        until: Instant::now() + budget.remaining(),
    }
    .run()
    .await;
    match right_sizing.stopped_after {
        Some(id) => state.insert(RIGHT_SIZED_UP_TO.to_string(), json!(id.to_string())),
        None => state.remove(RIGHT_SIZED_UP_TO),
    };

    let cloud_account_ids: Vec<Uuid> = read
        .accounts
        .iter()
        .filter_map(|outcome| {
            rows.get(&js::trim(&outcome.account_id).to_lowercase())
                .map(|row| row.id)
        })
        .collect();
    let stored = load_savings_by_account(pool, project_id, &cloud_account_ids).await?;
    let commitments: HashMap<String, Map<String, Value>> = read
        .commitments
        .iter()
        .map(|(account_id, summary)| {
            let mut summary = summary.clone();
            if let Some(inventory) = &read.commitment_inventory {
                let mut status = Map::new();
                status.insert("state".to_string(), json!(inventory.state.as_str()));
                if let Some(message) = inventory
                    .message
                    .as_deref()
                    .filter(|message| !message.is_empty())
                {
                    status.insert("message".to_string(), json!(message));
                }
                summary.insert("inventory".to_string(), Value::Object(status));
            }
            (js::trim(account_id).to_lowercase(), summary)
        })
        .collect();

    for outcome in &read.accounts {
        let account_key = js::trim(&outcome.account_id).to_lowercase();
        let Some(row) = rows.get(&account_key) else {
            continue;
        };
        let mut summary =
            summarize_account_savings(stored.get(&row.id).map_or(&[][..], Vec::as_slice), now);
        if let Some(kept) = keep_commitments(
            commitments.get(&account_key),
            stored_commitments(row.savings_summary.as_ref()),
        ) {
            summary.insert("commitments".to_string(), Value::Object(kept));
        }
        if outcome.state != CostState::Reading {
            summary.insert("state".to_string(), json!(outcome.state.as_str()));
            if let Some(message) = &outcome.message {
                summary.insert("message".to_string(), json!(message));
            }
        }
        sqlx::query(r#"UPDATE "CloudAccount" SET "savingsSummary" = $2 WHERE "_id" = $1"#)
            .bind(row.id)
            .bind(Value::Object(summary))
            .execute(pool)
            .await?;
    }

    // Keep the accounts' commitments in step (`CloudCommitmentWriter`) and evaluate commitment
    // alerts against them right away. A list that could not be read at all keeps what it had.
    let evaluator = CommitmentEvaluator::new(lane.deps);
    if let Some(inventory) = &read.commitment_inventory {
        if inventory.state == CostState::Reading || !inventory.records.is_empty() {
            let fallback_account_id = read
                .commitments
                .first()
                .map(|(account_id, _)| account_id.as_str())
                .filter(|id| !id.is_empty())
                .or_else(|| {
                    read.accounts
                        .first()
                        .map(|outcome| outcome.account_id.as_str())
                        .filter(|id| !id.is_empty())
                });
            let kept = write_commitments(
                pool,
                project_id,
                provider,
                inventory,
                &row_ids(&rows),
                &read_accounts(&read.accounts),
                fallback_account_id,
                now,
            )
            .await?;
            evaluator
                .resolve_gone(project_id, &kept.orphaned_alert_ids)
                .await;
        }
    }
    if let Err(err) = evaluator.evaluate_project(project_id, now).await {
        tracing::error!(
            project_id = %project_id,
            "Cloud commitments of project {project_id} could not be checked: {err}"
        );
    }

    // OneUptime AI on the savings just kept (#15769): each it could act on proposed to its
    // resource's owner, made without asking where an AI rule for savings allows it, or left;
    // a proposal of a saving no longer made expires. Never fails the read.
    let read_account_ids: Vec<Uuid> = read
        .accounts
        .iter()
        .filter(|outcome| outcome.state == CostState::Reading)
        .filter_map(|outcome| {
            rows.get(&js::trim(&outcome.account_id).to_lowercase())
                .map(|row| row.id)
        })
        .collect();
    crate::cloud_savings::ai::evaluate_accounts(pool, project_id, &read_account_ids, now).await;

    Ok((written.created + written.updated, right_sizing.kept))
}

/// `runSavings`: the ways to spend less the connection's cloud recommends, once a day - read
/// from its recommender, kept in step, and each account's summary written. The error is a
/// refused credential, which fails the connection's read; anything else is a warning, and the
/// savings are read again within the hour. `budget` is what the read leaves the lane; `None` when
/// too little is left to start it.
pub async fn run_savings(
    lane: &CostLane<'_>,
    state: &mut Map<String, Value>,
    now: DateTime<Utc>,
    budget: Option<ReadBudget>,
) -> Result<SavingsLaneOutcome, CloudError> {
    if !matches!(lane.settings.provider.as_str(), "aws" | "azure" | "gcp")
        || !is_savings_due(state, now)
    {
        return Ok(SavingsLaneOutcome::default());
    }
    let Some(budget) = budget else {
        return Ok(SavingsLaneOutcome::default());
    };
    let known = match load_known_resources(
        &lane.deps.pool,
        lane.settings.project_id,
        lane.settings.connection_id,
    )
    .await
    {
        Ok(known) => known,
        Err(error) => {
            retry_soon(state, now);
            return Ok(SavingsLaneOutcome {
                ran: true,
                warnings: vec![format!("{COULD_NOT_READ}{error}")],
                recommendations: 0,
                right_sized: 0,
            });
        }
    };
    let read = match read_with_connector(lane, state, &known, now, &budget).await {
        Ok(read) => read,
        Err(error) if error.kind == FailureKind::Authentication => return Err(error),
        Err(error) => {
            retry_soon(state, now);
            return Ok(SavingsLaneOutcome {
                ran: true,
                warnings: vec![format!("{COULD_NOT_READ}{}", error.message)],
                recommendations: 0,
                right_sized: 0,
            });
        }
    };
    let mut warnings = read.warnings.clone();
    match keep_savings(lane, state, &read, now, &budget).await {
        Ok((recommendations, right_sized)) => {
            state.insert("savingsReadAt".to_string(), json!(iso(now)));
            Ok(SavingsLaneOutcome {
                ran: true,
                warnings,
                recommendations,
                right_sized,
            })
        }
        Err(error) => {
            warnings.push(format!("{COULD_NOT_KEEP}{error}"));
            retry_soon(state, now);
            Ok(SavingsLaneOutcome {
                ran: true,
                warnings,
                recommendations: 0,
                right_sized: 0,
            })
        }
    }
}

/// What Node's savings modules made of the same inputs (at `9d77202ce4e`, by a script run
/// against them): the parity tests' fixture.
#[cfg(test)]
pub(crate) fn tests_fixture() -> Result<Value, serde_json::Error> {
    serde_json::from_str(include_str!("fixtures/node_cloud_savings.json"))
}

/// A recommendation and a cloud's failure as the fixture writes them.
#[cfg(test)]
pub(crate) mod json {
    use super::{CommitmentDetails, SavingRecord};
    use crate::cloud_savings::cloud::{CloudError, FailureKind};
    use ou_model_hooks::js;
    use serde_json::{json, Value};

    /// A recommendation as Node's JSON of it.
    pub fn record(record: &SavingRecord) -> Value {
        let mut value = json!({
            "recommendationId": record.recommendation_id,
            "accountId": record.account_id,
            "region": record.region,
            "resourceId": record.resource_id,
            "resourceType": record.resource_type,
            "resourceName": record.resource_name,
            "kind": record.kind.as_str(),
            "action": record.action,
            "currentConfiguration": record.current_configuration,
            "recommendedConfiguration": record.recommended_configuration,
            "monthlySavings": js::number_value(record.monthly_savings),
            "monthlyCost": record.monthly_cost.map_or(Value::Null, js::number_value),
            "currency": record.currency,
            "effort": record.effort,
            "source": record.source,
        });
        if let Some(details) = &record.commitment_details {
            value["commitmentDetails"] = CommitmentDetails::to_json(details);
        }
        value
    }

    /// A recommendation or nothing, as Node's JSON of it.
    pub fn or_null(record: Option<SavingRecord>) -> Value {
        record.as_ref().map_or(Value::Null, self::record)
    }

    /// A cloud's failure as the fixture names it: its kind, message and answer.
    pub fn error(case: &Value) -> CloudError {
        CloudError {
            message: case["message"].as_str().unwrap_or_default().to_string(),
            kind: match case["kind"].as_str().unwrap_or_default() {
                "authentication" => FailureKind::Authentication,
                "permission" => FailureKind::Permission,
                "settings" => FailureKind::Settings,
                "rate-limited" => FailureKind::RateLimited,
                "unavailable" => FailureKind::Unavailable,
                _ => FailureKind::Other,
            },
            status: None,
            body: case["body"].as_str().unwrap_or_default().to_string(),
        }
    }

    /// A state and a message as Node's JSON of them.
    pub fn failure((state, message): (crate::cloud_costs::records::CostState, String)) -> Value {
        json!({ "state": state.as_str(), "message": message })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn cases<'a>(
        fixture: &'a Value,
        key: &str,
    ) -> Result<&'a Vec<Value>, Box<dyn std::error::Error>> {
        fixture[key]
            .as_array()
            .ok_or_else(|| format!("the fixture has no {key}").into())
    }

    #[test]
    fn terms_and_payment_options_are_read_as_node_read_them() -> TestResult {
        let fixture = tests_fixture()?;
        for case in cases(&fixture, "terms")? {
            let read = read_term_months(Some(&case[0]));
            assert_eq!(
                read.map_or(Value::Null, js::number_value),
                case[1],
                "{}",
                case[0]
            );
        }
        for case in cases(&fixture, "payments")? {
            assert_eq!(
                read_payment_option(Some(&case[0])).map_or(Value::Null, Value::from),
                case[1],
                "{}",
                case[0]
            );
        }
        Ok(())
    }

    #[test]
    fn an_accounts_savings_are_summed_as_node_summed_them() -> TestResult {
        let fixture = tests_fixture()?;
        let now = DateTime::parse_from_rfc3339("2026-12-18T10:07:30.000Z")?.with_timezone(&Utc);
        for case in cases(&fixture, "summaries")? {
            let savings: Vec<KeptSaving> = case[0]
                .as_array()
                .ok_or("no savings")?
                .iter()
                .map(|saving| KeptSaving {
                    monthly_savings: saving["monthlySavings"].as_f64().unwrap_or(f64::NAN),
                    currency: saving["currency"].as_str().unwrap_or_default().to_string(),
                    kind: saving["kind"].as_str().unwrap_or_default().to_string(),
                })
                .collect();
            assert_eq!(
                Value::Object(summarize_account_savings(&savings, now)),
                case[1],
                "{}",
                case[0]
            );
        }
        Ok(())
    }

    #[test]
    fn kept_commitments_are_read_back_as_node_read_them() -> TestResult {
        let fixture = tests_fixture()?;
        for case in cases(&fixture, "readCommitmentSummaries")? {
            assert_eq!(
                read_commitment_summary(Some(&case[0])).map_or(Value::Null, Value::Object),
                case[1],
                "{}",
                case[0]
            );
        }
        for case in cases(&fixture, "storedCommitments")? {
            assert_eq!(
                stored_commitments(Some(&case[0])).map_or(Value::Null, Value::Object),
                case[1],
                "{}",
                case[0]
            );
        }
        Ok(())
    }

    fn summary(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn commitments_read_replace_the_kept_ones_unless_they_could_not_be_read() {
        let previous = summary(
            json!({ "state": "reading", "kinds": [{ "kind": "reservations" }], "readAt": "then" }),
        );
        let read = summary(json!({ "state": "reading", "kinds": [], "readAt": "now" }));
        let refused = summary(json!({ "state": "not-allowed", "message": "No.", "kinds": [] }));
        let failed = summary(json!({ "state": "failed", "kinds": [] }));
        // None read: what was kept stays.
        assert_eq!(
            keep_commitments(None, Some(previous.clone())),
            Some(previous.clone())
        );
        assert_eq!(keep_commitments(None, None), None);
        // Read: what was read.
        assert_eq!(
            keep_commitments(Some(&read), Some(previous.clone())),
            Some(read.clone())
        );
        // Not read, with figures kept: the figures stay, said to be out of date.
        assert_eq!(
            keep_commitments(Some(&refused), Some(previous.clone())),
            Some(summary(
                json!({ "state": "not-allowed", "message": "No.", "kinds": [{ "kind": "reservations" }], "readAt": "then" })
            ))
        );
        let mut with_message = previous.clone();
        with_message.insert("message".to_string(), json!("old"));
        assert_eq!(
            keep_commitments(Some(&failed), Some(with_message)),
            Some(summary(
                json!({ "state": "failed", "kinds": [{ "kind": "reservations" }], "readAt": "then" })
            ))
        );
        // Not read, and nothing kept before: why not.
        assert_eq!(
            keep_commitments(Some(&refused), None),
            Some(refused.clone())
        );
        assert_eq!(
            keep_commitments(Some(&refused), Some(read.clone())),
            Some(refused)
        );
    }

    #[tokio::test]
    async fn cloud_costs_savings_run_savings_and_keep_commitments_pg_coverage_push(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pid = Uuid::new_v4();
        let conn_id = Uuid::new_v4();
        let acct_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'SavCo', $2, NOW(), NOW(), 1)"#,
        )
        .bind(pid)
        .bind(format!("sav-{}", pid.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "CloudConnection" ("_id", "projectId", "name", "provider", "secrets", "isEnabled", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'AWS Sav', 'aws', '{}'::jsonb, TRUE, NOW(), NOW(), 1)"#,
        )
        .bind(conn_id)
        .bind(pid)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "CloudAccount" (
                   "_id", "projectId", "cloudConnectionId", "name", "provider", "accountId", "environment",
                   "isAiInvestigationEnabled", "isAiLogReadEnabled", "aiRemediationMode",
                   "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, $3, 'Prod', 'aws', '111122223333', 'Production', FALSE, FALSE, 'Off', NOW(), NOW(), 1)"#,
        )
        .bind(acct_id)
        .bind(pid)
        .bind(conn_id)
        .execute(&pool)
        .await?;

        let service = std::sync::Arc::new(ou_db_pg::PgService::new(
            std::sync::Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::default(),
        ));
        let cache: std::sync::Arc<dyn ou_cache::CacheBackend> =
            std::sync::Arc::new(ou_cache::LocalCacheBackend::new(100));
        let deps = ou_workers::ExecutorDeps::new(pool.clone(), service, cache);
        let clouds = crate::cloud_savings::clouds::Clouds::local(
            "http://127.0.0.1:1",
            crate::cloud_savings::aws::AwsKeys {
                access_key_id: "k".into(),
                secret_access_key: "s".into(),
                session_token: None,
            },
        )?;
        let now = Utc::now();

        let short = || {
            Some(ReadBudget::new(
                CLOUD_SAVINGS_MAX_REQUESTS,
                Duration::from_secs(5),
            ))
        };

        // 1. Unsupported provider & budget=None early exits
        let bad_provider = crate::cloud_savings::cloud::ConnectionSettings {
            project_id: pid,
            connection_id: conn_id,
            provider: "digitalocean".into(),
            config: Map::new(),
            secrets: Map::new(),
        };
        let mut st = Map::new();
        let lane_bad = CostLane {
            deps: &deps,
            clouds: &clouds,
            settings: &bad_provider,
            connection_name: "DO",
            base_url: "https://oneuptime.test",
            accounts: &[],
            read_interval: chrono::Duration::hours(1),
            evaluate_budgets: false,
        };
        assert!(
            !run_savings(&lane_bad, &mut st, now, short())
                .await
                .map_err(|e| e.message)?
                .ran
        );

        let aws_settings = crate::cloud_savings::cloud::ConnectionSettings {
            project_id: pid,
            connection_id: conn_id,
            provider: "aws".into(),
            config: Map::from_iter([("authMethod".into(), json!("aws-access-key"))]),
            secrets: Map::from_iter([
                ("accessKeyId".into(), json!("AKIA")),
                ("secretAccessKey".into(), json!("SECRET")),
            ]),
        };
        let accounts = vec!["111122223333".to_string()];
        let lane = CostLane {
            deps: &deps,
            clouds: &clouds,
            settings: &aws_settings,
            connection_name: "AWS Sav",
            base_url: "https://oneuptime.test",
            accounts: &accounts,
            read_interval: chrono::Duration::hours(1),
            evaluate_budgets: false,
        };
        assert!(
            !run_savings(&lane, &mut st, now, None)
                .await
                .map_err(|e| e.message)?
                .ran
        );

        // 2. Unreachable endpoint returns warning + sets retry_soon in state
        let out_warn = run_savings(&lane, &mut st, now, short())
            .await
            .map_err(|e| e.message)?;
        assert!(out_warn.ran);
        assert!(!out_warn.warnings.is_empty());

        // 3. keep_savings directly with commitment_inventory & Reading account covers lines 1155-1215
        let read = SavingsRead {
            accounts: vec![crate::cloud_costs::records::AccountOutcome::new(
                "111122223333",
                CostState::Reading,
                None,
            )],
            recommendations: Vec::new(),
            commitments: vec![(
                "111122223333".into(),
                summary(json!({"state": "reading", "kinds": []})),
            )],
            commitment_inventory: Some(CommitmentInventoryRead {
                state: CostState::Reading,
                records: Vec::new(),
                complete: true,
                message: None,
            }),
            warnings: Vec::new(),
            complete: true,
        };
        let budget = ReadBudget::new(1, Duration::from_secs(5));
        let kept = keep_savings(&lane, &mut st, &read, now, &budget).await?;
        assert_eq!(kept, (0, 0));

        // 4. Closed pool triggers load_known_resources error branch in run_savings cleanly
        let closed_pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_lazy("postgres://postgres:postgres@127.0.0.1:1/closed")?;
        closed_pool.close().await;
        let closed_deps = ou_workers::ExecutorDeps::new(
            closed_pool,
            std::sync::Arc::clone(&deps.service),
            std::sync::Arc::clone(&deps.cache),
        );
        let closed_lane = CostLane {
            deps: &closed_deps,
            ..lane
        };
        let mut st2 = Map::new();
        let closed_out = run_savings(&closed_lane, &mut st2, now, short())
            .await
            .map_err(|e| e.message)?;
        assert!(closed_out.ran);
        assert!(!closed_out.warnings.is_empty());
        Ok(())
    }
}
