//! What each Azure subscription costs per day, by resource and service, from Cost Management
//! (Node's `AzureCloudConnector.readCosts`, `AzureCosts` and `AzureCostSlices`, #12584).
//!
//! - A subscription's costs are a query of each cost type - amortized at every read, actual
//!   once a day, so the bases cost the tenant half again its query units, not twice - grouped
//!   by resource and service. A resource's Region is the one OneUptime holds for it. Each cost
//!   comes in the subscription's billing currency and, as Microsoft converted it, in US
//!   dollars, kept only when they are a conversion.
//! - The subscriptions are read one after another at the pace the tenant's quotas allow
//!   ([`super::azure_pacing`]): the least recently read first, so a read that stops part way
//!   reaches the others next. One Cost Management's limits put off - and every one after it -
//!   is queued, with when it may be read; one that cannot be read says why, and the others are
//!   read.
//! - A subscription too large for one read is read a few days at a time, newest first, each
//!   cost type in step with the other, and the next read carries on where this one stopped.
//!   Where each subscription's read got to is handed back (`progress`), for the lane to keep
//!   once what was read is written.

use super::accounts::TaggedResource;
use super::azure_pacing::{query_qpu, CostReader, Management, QueryError};
use super::lane::resource_key;
use super::records::{
    order_least_recently_read, AccountOutcome, CostRecord, CostState, CostWrite, CostsRead,
    ReadBudget, Window, CLOUD_COST_DEFAULT_CURRENCY,
};
use crate::cloud_budgets::costs::{add_days, is_usd, start_of_month, CostBasis};
use crate::cloud_budgets::words::to_day;
use crate::cloud_savings::cloud::{split_list, CloudError, ConnectionSettings, FailureKind};
use crate::cloud_savings::clouds::Clouds;
use chrono::{DateTime, Duration as ChronoDuration, NaiveDate, SecondsFormat, TimeZone, Utc};
use serde_json::{json, Map, Value};
use std::collections::HashMap;

/// Cost Management's Query API version.
pub const COST_MANAGEMENT_API_VERSION: &str = "2023-11-01";
/// Resource Manager's subscriptions API version.
const SUBSCRIPTIONS_API_VERSION: &str = "2022-12-01";
/// Pages of one subscription's costs at most (`AZURE_COST_MAX_PAGES`).
pub const COST_MAX_PAGES: usize = 10;
/// How long after a subscription's actual cost was read it is read again: once a day, every
/// other read (`AZURE_ACTUAL_COSTS_INTERVAL_MS`).
pub const ACTUAL_COSTS_INTERVAL_HOURS: i64 = 20;
/// The most days one query asks for once a subscription's are split: a month.
pub const MAX_QUERY_DAYS: i64 = 31;
/// A read in progress whose last day is longer ago than this is begun afresh.
pub const READ_MEMORY_DAYS: i64 = 6;
/// The most subscriptions a connection's read is about (`AZURE_MAX_SUBSCRIPTIONS`).
pub const MAX_SUBSCRIPTIONS: usize = 50;
/// When each subscription's actual cost was read is remembered a week.
const ACTUAL_READ_AT_MEMORY_DAYS: i64 = 7;
/// Pages of the subscriptions list at most.
const SUBSCRIPTION_MAX_PAGES: usize = 20;

/// The cost datasets Cost Management answers a query from (`AzureCostType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CostType {
    /// Its purchases spread over the days and resources they covered.
    Amortized,
    /// As billed.
    Actual,
}

impl CostType {
    /// How a query names it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Amortized => "AmortizedCost",
            Self::Actual => "ActualCost",
        }
    }

    /// What it brings: actual cost is billed; amortized is amortized and net.
    fn bases(self) -> Vec<CostBasis> {
        match self {
            Self::Amortized => vec![CostBasis::Amortized, CostBasis::Net],
            Self::Actual => vec![CostBasis::Billed],
        }
    }
}

/// The cost types in the order a read asks for them when level.
const COST_TYPES: [CostType; 2] = [CostType::Amortized, CostType::Actual];

/// A day at UTC midnight as Node's `toISOString` writes it.
fn iso_day(day: NaiveDate) -> String {
    iso(Utc.from_utc_datetime(&day.and_time(chrono::NaiveTime::MIN)))
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn iso_ms(ms: i64) -> String {
    Utc.timestamp_millis_opt(ms)
        .single()
        .map_or_else(|| iso(Utc::now()), iso)
}

fn parse_time(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text.trim())
        .ok()
        .map(|at| at.with_timezone(&Utc))
}

/// `readAzureUsageDate`: Cost Management's UsageDate - 20261102, or "20261102" - as a day.
pub fn usage_date(value: Option<&Value>) -> String {
    let text = match value {
        Some(Value::Number(number)) => number.as_i64().map(|n| n.to_string()).unwrap_or_default(),
        Some(Value::String(text)) => text.trim().to_string(),
        _ => String::new(),
    };
    if text.len() != 8 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return String::new();
    }
    format!("{}-{}-{}", &text[0..4], &text[4..6], &text[6..8])
}

/// `isAzureActualCostDue`: whether a subscription's actual cost is due on this read.
pub fn is_actual_cost_due(last_read_at: Option<&str>, now: DateTime<Utc>) -> bool {
    last_read_at
        .and_then(parse_time)
        .is_none_or(|at| now - at >= ChronoDuration::hours(ACTUAL_COSTS_INTERVAL_HOURS))
}

/// `mergeAzureCostRecords`: one subscription's records on each basis, from its amortized rows
/// and - when they were read - its actual ones: one record per day, resource, service and
/// currency. A subscription's net cost is its amortized cost (credits are taken off at the
/// billing account, which its connection cannot read). Without actual rows the billed figure
/// is nothing, and the read says it did not bring it.
pub fn merge_records(amortized: &[CostRecord], actual: Option<&[CostRecord]>) -> Vec<CostRecord> {
    let has_in_usd = |record: &CostRecord| {
        is_usd(&record.currency) || record.amount_in_usd.is_some_and(f64::is_finite)
    };
    let actual_in_usd = actual.is_some_and(|actual| actual.iter().all(has_in_usd));
    let amortized_in_usd = amortized.iter().all(has_in_usd);
    let mut merged: Vec<CostRecord> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    let mut entry_of = |record: &CostRecord| -> usize {
        let key = json!([
            record.account_id.to_lowercase(),
            record.day,
            record.resource_id,
            record.service,
            record.region,
            record.currency
        ])
        .to_string();
        if let Some(at) = index.get(&key) {
            return *at;
        }
        let is_other = !is_usd(&record.currency);
        merged.push(CostRecord {
            account_id: record.account_id.clone(),
            day: record.day.clone(),
            service: record.service.clone(),
            region: record.region.clone(),
            resource_id: record.resource_id.clone(),
            currency: record.currency.clone(),
            amount: 0.0,
            amortized_amount: Some(0.0),
            net_amount: Some(0.0),
            amount_in_usd: (is_other && actual_in_usd).then_some(0.0),
            amortized_amount_in_usd: (is_other && amortized_in_usd).then_some(0.0),
            net_amount_in_usd: (is_other && amortized_in_usd).then_some(0.0),
            ..CostRecord::default()
        });
        index.insert(key, merged.len() - 1);
        merged.len() - 1
    };
    let mut actual_entries = Vec::new();
    for record in actual.unwrap_or(&[]) {
        actual_entries.push((entry_of(record), record));
    }
    let mut amortized_entries = Vec::new();
    for record in amortized {
        amortized_entries.push((entry_of(record), record));
    }
    for (at, record) in actual_entries {
        let entry = &mut merged[at];
        entry.amount += record.amount;
        if actual_in_usd && !is_usd(&record.currency) {
            entry.amount_in_usd =
                Some(entry.amount_in_usd.unwrap_or(0.0) + record.amount_in_usd.unwrap_or(0.0));
        }
    }
    for (at, record) in amortized_entries {
        let entry = &mut merged[at];
        entry.amortized_amount = Some(entry.amortized_amount.unwrap_or(0.0) + record.amount);
        entry.net_amount = Some(entry.net_amount.unwrap_or(0.0) + record.amount);
        if amortized_in_usd && !is_usd(&record.currency) {
            let in_usd = record.amount_in_usd.unwrap_or(0.0);
            entry.amortized_amount_in_usd =
                Some(entry.amortized_amount_in_usd.unwrap_or(0.0) + in_usd);
            entry.net_amount_in_usd = Some(entry.net_amount_in_usd.unwrap_or(0.0) + in_usd);
        }
    }
    merged
}

/// `hasAzureCostsInUsd`: whether a read's dollars (CostUSD) are Microsoft's conversion of its
/// costs, so they may be kept - every cost billed in another currency has them, of the same
/// sign and never nothing for a cent or more, and at least one is not its billed figure over
/// again. A read with nothing billed in another currency has nothing to convert.
pub fn has_costs_in_usd(records: &[CostRecord]) -> bool {
    let mut other = false;
    let mut converted = false;
    for record in records {
        if is_usd(&record.currency) || record.amount == 0.0 {
            continue;
        }
        other = true;
        let Some(in_usd) = record.amount_in_usd.filter(|value| value.is_finite()) else {
            return false;
        };
        if record.amount.abs() >= super::writer::CLOUD_COST_IN_USD_CHECK_MIN
            && (in_usd == 0.0 || in_usd.signum() != record.amount.signum())
        {
            return false;
        }
        if in_usd != 0.0 && in_usd != record.amount {
            converted = true;
        }
    }
    !other || converted
}

/// `isAzureCostUsdRefused`: Cost Management refused a query for asking for CostUSD - a request
/// it turns away for what it asked (400) that names it.
fn is_usd_refused(error: &QueryError) -> bool {
    match error {
        QueryError::Cloud(error) if error.status == Some(400) => {
            format!("{} {}", error.body, error.message)
                .to_lowercase()
                .contains("costusd")
        }
        _ => false,
    }
}

/// `getAzureCostPeriod`: the period a query of the days asks for.
fn period_of(window: Window) -> Value {
    let last = add_days(window.end, -1);
    json!({
        "from": format!("{}T00:00:00Z", to_day(window.start)),
        "to": format!("{}T23:59:59Z", to_day(last)),
    })
}

/// `getAzureCostWindowQpu`: the query units a query of those days costs.
pub fn window_qpu(window: Window) -> f64 {
    query_qpu(window.start, add_days(window.end, -1))
}

/// A cell's text, as Node's `readText` reads it.
fn text_of(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.trim().to_string(),
        Some(Value::Number(number)) => number.to_string(),
        _ => String::new(),
    }
}

/// A cell as a number: `Number(cell)`.
fn number_of(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(text)) if text.trim().is_empty() => 0.0,
        Some(Value::String(text)) => text.trim().parse().unwrap_or(f64::NAN),
        Some(Value::Null) | None => f64::NAN,
        Some(Value::Bool(flag)) => f64::from(u8::from(*flag)),
        _ => f64::NAN,
    }
}

/// `readAzureCosts`: one cost type's daily costs of a subscription over `window`, asked with
/// its dollars, and again without them when Cost Management refuses them. `false` when a page
/// limit stopped it.
async fn read_costs_of(
    reader: &CostReader<'_>,
    subscription_id: &str,
    window: Window,
    regions: &HashMap<String, String>,
    kind: CostType,
) -> Result<(Vec<CostRecord>, bool), QueryError> {
    match query_costs(reader, subscription_id, window, regions, kind, true).await {
        Err(error) if is_usd_refused(&error) => {
            query_costs(reader, subscription_id, window, regions, kind, false).await
        }
        answer => answer,
    }
}

/// One query of a subscription's daily costs, each in its billing currency and - asked
/// `in_usd` - in US dollars as Microsoft converted it, the dollars kept only when the read's
/// are a conversion.
async fn query_costs(
    reader: &CostReader<'_>,
    subscription_id: &str,
    window: Window,
    regions: &HashMap<String, String>,
    kind: CostType,
    in_usd: bool,
) -> Result<(Vec<CostRecord>, bool), QueryError> {
    let mut aggregation = json!({"totalCost": {"name": "Cost", "function": "Sum"}});
    if in_usd {
        aggregation["totalCostUSD"] = json!({"name": "CostUSD", "function": "Sum"});
    }
    let body = json!({
        "type": kind.as_str(),
        "timeframe": "Custom",
        "timePeriod": period_of(window),
        "dataset": {
            "granularity": "Daily",
            "aggregation": aggregation,
            "grouping": [
                {"type": "Dimension", "name": "ResourceId"},
                {"type": "Dimension", "name": "ServiceName"},
            ],
        },
    });
    let scope = subscription_scope(subscription_id);
    let step = match kind {
        CostType::Amortized => "amortized cost query",
        CostType::Actual => "cost query",
    };
    let mut records: Vec<CostRecord> = Vec::new();
    let mut has_usd_column = in_usd;
    let mut on_page = |properties: &Map<String, Value>| {
        let columns: Vec<String> = properties
            .get("columns")
            .and_then(Value::as_array)
            .map(|columns| {
                columns
                    .iter()
                    .map(|column| text_of(column.get("name")).to_lowercase())
                    .collect()
            })
            .unwrap_or_default();
        let at = |name: &str| columns.iter().position(|column| column == name);
        let cost_at = at("cost").or_else(|| at("pretaxcost"));
        let usd_at = at("costusd").or_else(|| at("pretaxcostusd"));
        let day_at = at("usagedate");
        let resource_at = at("resourceid");
        let service_at = at("servicename");
        let currency_at = at("currency");
        let rows = properties
            .get("rows")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice);
        // A page with rows and no dollars: the read has none to keep.
        if usd_at.is_none() && !rows.is_empty() {
            has_usd_column = false;
        }
        for row in rows {
            let cells = row.as_array().map_or(&[][..], Vec::as_slice);
            let cell = |index: Option<usize>| index.and_then(|index| cells.get(index));
            let amount = number_of(cell(cost_at));
            let day = usage_date(cell(day_at));
            if day.is_empty() || !amount.is_finite() || amount == 0.0 {
                continue;
            }
            let resource_id = resource_key("azure", &text_of(cell(resource_at)));
            let currency = {
                let currency = text_of(cell(currency_at));
                if currency.is_empty() {
                    CLOUD_COST_DEFAULT_CURRENCY.to_string()
                } else {
                    currency
                }
            };
            // A cost billed in dollars is its own figure in them: it says none.
            let in_usd = match cell(usd_at) {
                Some(Value::Null) | None => f64::NAN,
                Some(Value::String(text)) if text.is_empty() => f64::NAN,
                Some(value) if !is_usd(&currency) => number_of(Some(value)),
                Some(_) => f64::NAN,
            };
            records.push(CostRecord {
                account_id: subscription_id.to_string(),
                day,
                service: text_of(cell(service_at)),
                region: regions.get(&resource_id).cloned().unwrap_or_default(),
                resource_id,
                currency,
                amount,
                amount_in_usd: in_usd.is_finite().then_some(in_usd),
                ..CostRecord::default()
            });
        }
    };
    let complete = reader
        .query(
            &scope,
            COST_MANAGEMENT_API_VERSION,
            &body,
            window_qpu(window),
            step,
            COST_MAX_PAGES,
            &mut on_page,
        )
        .await?;
    // The read's dollars, kept whole or not at all.
    if !has_usd_column || !has_costs_in_usd(&records) {
        for record in &mut records {
            record.amount_in_usd = None;
        }
    }
    Ok((records, complete))
}

/// `/subscriptions/${encodeURIComponent(subscriptionId)}`.
fn subscription_scope(subscription_id: &str) -> String {
    format!(
        "/subscriptions/{}",
        percent_encoding::utf8_percent_encode(
            subscription_id,
            crate::cloud_savings::cloud::URI_COMPONENT,
        )
    )
}

// ---------------------------------------------------------------------------------------------
// A subscription read a few days at a time (`AzureCostSlices`)
// ---------------------------------------------------------------------------------------------

/// A subscription's read in progress (`AzureCostReadProgress`), kept between reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadProgress {
    /// The read's first day.
    pub start: NaiveDate,
    /// The day after its last.
    pub end: NaiveDate,
    /// The first day of amortized cost already read.
    pub amortized_from: NaiveDate,
    /// The first day of actual cost already read, when it is read.
    pub actual_from: Option<NaiveDate>,
}

impl ReadProgress {
    /// `startAzureCostRead`: a new read of a subscription over the window, nothing read yet.
    pub fn start(window: Window, actual: bool) -> Self {
        Self {
            start: window.start,
            end: window.end,
            amortized_from: window.end,
            actual_from: actual.then_some(window.end),
        }
    }

    /// `isAzureCostReadDone`: every cost type it reads has all its days.
    pub fn is_done(&self) -> bool {
        self.amortized_from <= self.start && self.actual_from.is_none_or(|from| from <= self.start)
    }

    fn first_read_of(&self, kind: CostType) -> NaiveDate {
        match kind {
            CostType::Amortized => self.amortized_from,
            CostType::Actual => self.actual_from.unwrap_or(self.start),
        }
    }

    /// As the connection keeps it.
    pub fn to_json(self) -> Value {
        let mut kept = Map::new();
        kept.insert("start".to_string(), json!(iso_day(self.start)));
        kept.insert("end".to_string(), json!(iso_day(self.end)));
        kept.insert(
            "amortizedFrom".to_string(),
            json!(iso_day(self.amortized_from)),
        );
        if let Some(from) = self.actual_from {
            kept.insert("actualFrom".to_string(), json!(iso_day(from)));
        }
        Value::Object(kept)
    }

    /// `readAzureCostProgress`: a read as the connection kept it - `None` when it is not one
    /// (days that are not UTC midnights, a type read past its days), when it has nothing left
    /// to read, or when its last day is longer ago than [`READ_MEMORY_DAYS`].
    pub fn read(value: &Value, now: DateTime<Utc>) -> Option<Self> {
        let kept = value.as_object()?;
        let day_of = |field: &str| -> Option<NaiveDate> {
            let at = parse_time(kept.get(field)?.as_str()?)?;
            (at.time() == chrono::NaiveTime::MIN).then(|| at.date_naive())
        };
        let start = day_of("start")?;
        let end = day_of("end")?;
        let amortized_from = day_of("amortizedFrom")?;
        let has_actual = kept.get("actualFrom").is_some_and(|value| !value.is_null());
        let actual_from = if has_actual {
            Some(day_of("actualFrom")?)
        } else {
            None
        };
        if start >= end {
            return None;
        }
        let within = |day: NaiveDate| day >= start && day <= end;
        let end_at = Utc.from_utc_datetime(&end.and_time(chrono::NaiveTime::MIN));
        if !within(amortized_from)
            || actual_from.is_some_and(|from| !within(from))
            || now - end_at > ChronoDuration::days(READ_MEMORY_DAYS)
        {
            return None;
        }
        let read = Self {
            start,
            end,
            amortized_from,
            actual_from,
        };
        (!read.is_done()).then_some(read)
    }

    /// `getAzureCostReadShare`: how much of a read is done, from 0 to 1.
    pub fn share(&self) -> f64 {
        let days = (self.end - self.start).num_days();
        if days <= 0 {
            return 1.0;
        }
        let froms: Vec<NaiveDate> = std::iter::once(self.amortized_from)
            .chain(self.actual_from)
            .collect();
        let done: i64 = froms
            .iter()
            .map(|from| (self.end - *from).num_days().clamp(0, days))
            .sum();
        done as f64 / (froms.len() as i64 * days) as f64
    }

    /// `getNextAzureCostType`: the type a read asks for next - the one whose newest day not
    /// read yet is the newest, amortized first when level; `None` once each has all its days.
    pub fn next_type(&self) -> Option<CostType> {
        let mut next = None;
        let mut next_from = self.start;
        for kind in COST_TYPES {
            let from = match kind {
                CostType::Amortized => Some(self.amortized_from),
                CostType::Actual => self.actual_from,
            };
            if let Some(from) = from.filter(|from| *from > next_from) {
                next = Some(kind);
                next_from = from;
            }
        }
        next
    }
}

/// `readAzureCostQueryDays`: the days a query asks for, as the connection kept them - a whole
/// number of days up to a month; `None` (all the days left) for anything else.
pub fn read_query_days(value: &Value) -> Option<i64> {
    value
        .as_f64()
        .filter(|days| days.fract() == 0.0 && *days >= 1.0 && *days <= MAX_QUERY_DAYS as f64)
        .map(|days| days as i64)
}

/// What the connection keeps of its subscriptions' reads (`AzureCostMemory`): each one's read
/// in progress, and the days one of its queries asks for, by lower-case id.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Memory {
    /// Reads in progress.
    pub reads: HashMap<String, ReadProgress>,
    /// Days a query asks for.
    pub query_days: HashMap<String, i64>,
}

/// `readAzureCostMemory`: the reads in progress and query days the connection kept, for the
/// subscriptions it reads costs of now; one that left is forgotten, and so is anything kept
/// that is not what it should be.
pub fn read_memory(
    state: &Map<String, Value>,
    subscription_ids: &[String],
    now: DateTime<Utc>,
) -> Memory {
    let known: Vec<String> = subscription_ids
        .iter()
        .map(|id| id.to_lowercase())
        .collect();
    let mut memory = Memory::default();
    if let Some(Value::Object(reads)) = state.get("azureCostReads") {
        for (key, value) in reads {
            let key = key.to_lowercase();
            if let Some(read) = ReadProgress::read(value, now).filter(|_| known.contains(&key)) {
                memory.reads.insert(key, read);
            }
        }
    }
    if let Some(Value::Object(days)) = state.get("azureCostQueryDays") {
        for (key, value) in days {
            let key = key.to_lowercase();
            if let Some(days) = read_query_days(value).filter(|_| known.contains(&key)) {
                memory.query_days.insert(key, days);
            }
        }
    }
    memory
}

/// `planAzureCostSlice`: the days the next query of a cost type asks for - the newest not read
/// yet: every one left, while the subscription's queries take all of them; else at most
/// `query_days` of them, within the calendar month of the newest.
pub fn plan_slice(start: NaiveDate, from: NaiveDate, query_days: Option<i64>) -> Window {
    let Some(days) = query_days else {
        return Window { start, end: from };
    };
    let month_start = start_of_month(add_days(from, -1));
    let days_back = add_days(from, -days.max(1));
    Window {
        start: start.max(month_start).max(days_back),
        end: from,
    }
}

/// `halveAzureCostQueryDays`: half, a day at least.
pub fn halve_query_days(days: i64) -> i64 {
    (days / 2).clamp(1, MAX_QUERY_DAYS)
}

/// `growAzureCostQueryDays`: twice as many, or all the days left again past a month.
pub fn grow_query_days(query_days: Option<i64>) -> Option<i64> {
    let grown = query_days? * 2;
    (grown <= MAX_QUERY_DAYS).then_some(grown)
}

fn span_days(window: Window) -> i64 {
    (window.end - window.start).num_days()
}

/// Why a subscription's read stopped before its last day (`AzureCostReadStop`).
#[derive(Debug, Clone, PartialEq)]
pub enum Stop {
    /// Cost Management's limits, or the read's own, put the rest off until then (ms).
    PutOff(i64),
    /// Cost Management refused or failed.
    Failed(CloudError),
    /// A query that cannot be read this way: why, in words to act on.
    Unreadable(String),
}

/// As much of one subscription's read as this read takes (`AzureSubscriptionCostsRead`).
#[derive(Debug, Clone, PartialEq)]
pub struct SubscriptionRead {
    /// Where its read got to, done or not.
    pub progress: ReadProgress,
    /// The days a query of it asks for from now on.
    pub query_days: Option<i64>,
    /// What this read brought in full.
    pub records: Vec<CostRecord>,
    /// The days each cost type was read over in full, with the bases each brought.
    pub writes: Vec<CostWrite>,
    /// Why it stopped short, when it did.
    pub stop: Option<Stop>,
}

/// `readAzureSubscriptionCosts`: one subscription's days not read yet, newest first, a query
/// at a time, until all are read, or the limits put the rest off, or a query fails. What was
/// read in full is handed back to be written, with where the read got to.
pub async fn read_subscription(
    reader: &CostReader<'_>,
    subscription_id: &str,
    read: ReadProgress,
    is_new: bool,
    query_days: Option<i64>,
    regions: &HashMap<String, String>,
) -> SubscriptionRead {
    let start = read.start;
    let mut progress = read;
    let mut spans: HashMap<CostType, Window> = HashMap::new();
    let mut amortized_records: Vec<CostRecord> = Vec::new();
    let mut actual_records: Vec<CostRecord> = Vec::new();
    let scope = subscription_scope(subscription_id);
    let mut query_days = query_days;

    let finish = |progress: ReadProgress,
                  query_days: Option<i64>,
                  spans: &HashMap<CostType, Window>,
                  amortized: &[CostRecord],
                  actual: &[CostRecord],
                  stop: Option<Stop>| {
        let mut writes = Vec::new();
        match (
            spans.get(&CostType::Amortized),
            spans.get(&CostType::Actual),
        ) {
            // Both types over the same days: every basis.
            (Some(amortized), Some(actual)) if amortized == actual => writes.push(CostWrite {
                window: *amortized,
                bases: None,
            }),
            _ => {
                for kind in COST_TYPES {
                    if let Some(span) = spans.get(&kind) {
                        writes.push(CostWrite {
                            window: *span,
                            bases: Some(kind.bases()),
                        });
                    }
                }
            }
        }
        SubscriptionRead {
            progress,
            query_days,
            records: merge_records(amortized, progress.actual_from.is_some().then_some(actual)),
            writes,
            stop,
        }
    };

    // Both types due on a read not begun: read whole or put off whole.
    if is_new && progress.actual_from.is_some() {
        let qpu = window_qpu(plan_slice(
            start,
            progress.first_read_of(CostType::Amortized),
            query_days,
        )) + window_qpu(plan_slice(
            start,
            progress.first_read_of(CostType::Actual),
            query_days,
        ));
        let fits_at = reader.when_fits(qpu, &scope).await;
        if fits_at > reader.deadline_ms() {
            return finish(
                progress,
                query_days,
                &spans,
                &amortized_records,
                &actual_records,
                Some(Stop::PutOff(fits_at)),
            );
        }
    }

    let mut is_first_query = true;
    loop {
        let Some(kind) = progress.next_type() else {
            return finish(
                progress,
                query_days,
                &spans,
                &amortized_records,
                &actual_records,
                None,
            );
        };
        let from = progress.first_read_of(kind);
        let slice = plan_slice(start, from, query_days);
        let days = span_days(slice);
        let pages_before = reader.answered_pages();
        let answer = read_costs_of(reader, subscription_id, slice, regions, kind).await;
        let (records, complete) = match answer {
            Ok(answer) => answer,
            Err(error) => {
                // Cut short with pages answered as the subscription's first query of the
                // read: more than a read takes, so the next asks half its days.
                let cut_short =
                    is_first_query && reader.answered_pages() > pages_before && days > 1;
                let stop = match error {
                    QueryError::Throttled(throttled) => {
                        if cut_short {
                            query_days = Some(halve_query_days(days));
                        }
                        // Cost Management's limits put it off until their time.
                        Stop::PutOff(throttled.retry_at_ms)
                    }
                    QueryError::BudgetSpent => {
                        if cut_short {
                            query_days = Some(halve_query_days(days));
                        }
                        // The read's own limits: until the next read.
                        Stop::PutOff(reader.now_ms())
                    }
                    QueryError::Cloud(error) => Stop::Failed(error),
                };
                return finish(
                    progress,
                    query_days,
                    &spans,
                    &amortized_records,
                    &actual_records,
                    Some(stop),
                );
            }
        };
        let pages = reader.answered_pages() - pages_before;
        is_first_query = false;
        if !complete {
            // Short of its page limit: a next page on another host, never asked.
            if pages < COST_MAX_PAGES {
                return finish(
                    progress,
                    query_days,
                    &spans,
                    &amortized_records,
                    &actual_records,
                    Some(Stop::Unreadable(
                        "Cost Management gave the subscription's next page of costs on another host, which OneUptime never asks: it keeps the costs it had.".to_string(),
                    )),
                );
            }
            if days <= 1 {
                return finish(
                    progress,
                    query_days,
                    &spans,
                    &amortized_records,
                    &actual_records,
                    Some(Stop::Unreadable(format!(
                        "One day of the subscription's costs is more than {COST_MAX_PAGES} pages, more than one query of Cost Management reads: it keeps the costs it had."
                    ))),
                );
            }
            // The same days again at once, in smaller queries.
            query_days = Some(halve_query_days(days));
            continue;
        }
        match kind {
            CostType::Amortized => amortized_records.extend(records),
            CostType::Actual => actual_records.extend(records),
        }
        let end = spans.get(&kind).map_or(from, |span| span.end);
        spans.insert(
            kind,
            Window {
                start: slice.start,
                end,
            },
        );
        match kind {
            CostType::Amortized => progress.amortized_from = slice.start,
            CostType::Actual => progress.actual_from = Some(slice.start),
        }
        // Every day it may ask, in a single page: the next query may ask twice as many.
        if pages <= 1 && query_days.is_some_and(|query_days| days >= query_days) {
            query_days = grow_query_days(query_days);
        }
    }
}

/// `describeAzureCostWrites`: a subscription's read, once all its days are read, as the lane
/// takes it - one write over all its days said as a read was before, anything else as each
/// write. The window, the bases and the writes of its outcome.
pub fn describe_writes(
    writes: &[CostWrite],
    read: &ReadProgress,
    asked: Window,
) -> (
    Option<Window>,
    Option<Vec<CostBasis>>,
    Option<Vec<CostWrite>>,
) {
    let window = Window {
        start: read.start,
        end: read.end,
    };
    match writes {
        [only] if only.window == window => (
            (window != asked).then_some(window),
            only.bases.clone(),
            None,
        ),
        _ => (None, None, Some(writes.to_vec())),
    }
}

/// `getAzureQueuedCostOutcome`: a subscription whose costs wait their turn, read from
/// `retry_at_ms`; one read in part says how much of it is read.
pub fn queued_outcome(
    subscription_id: &str,
    retry_at_ms: i64,
    read: Option<&ReadProgress>,
) -> AccountOutcome {
    let percent = read.map_or(0, |read| (read.share() * 100.0).floor() as i64);
    let at = iso_ms(retry_at_ms);
    let message = if percent > 0 {
        format!(
            "Azure Cost Management limits how fast the tenant's costs are read: {percent}% of these are read, and the rest are read from {at}."
        )
    } else {
        format!(
            "Azure Cost Management limits how fast the tenant's costs are read: these are read from {at}."
        )
    };
    AccountOutcome {
        retry_at: Some(at),
        ..AccountOutcome::new(subscription_id, CostState::Queued, Some(&message))
    }
}

/// `describeAzureQueuedShares`: of the subscriptions queued, how many are read in part and how
/// far they are; nothing when none is.
pub fn describe_queued_shares(queued: usize, shares: &[f64]) -> String {
    if shares.is_empty() {
        return String::new();
    }
    let percent = (100.0 * shares.iter().sum::<f64>() / shares.len() as f64).floor() as i64;
    let who = if queued == 1 {
        "Its costs are".to_string()
    } else if shares.len() == 1 {
        "1 of them is".to_string()
    } else {
        format!("{} of them are", shares.len())
    };
    format!(" {who} read a few days at a time, each read carrying on where the last stopped: {percent}% read so far.")
}

/// `explainExpiredAzureSecret`: an expired client secret said as what it is and what to do.
pub(crate) fn explain_expired_secret(error: CloudError) -> CloudError {
    if format!("{} {}", error.body, error.message).contains("AADSTS7000222") {
        return CloudError {
            message: "The app's client secret has expired. Run the setup command again and paste what it prints.".to_string(),
            kind: FailureKind::Authentication,
            ..error
        };
    }
    error
}

/// `describeAzureCostFailure`: why costs could not be read, in words the person can act on.
pub fn describe_cost_failure(error: &CloudError) -> (CostState, String) {
    if error.kind == FailureKind::Permission {
        return (
            CostState::NotAllowed,
            "The app may not read the subscription's costs: give it Cost Management Reader (run the setup command again).".to_string(),
        );
    }
    let body = error.body.to_lowercase();
    if body.contains("not supported") || body.contains("offer") {
        return (
            CostState::NotSetUp,
            "Cost Management does not answer for this subscription's offer type (a sponsorship or a free trial, for one).".to_string(),
        );
    }
    (CostState::Failed, error.message.chars().take(500).collect())
}

/// The subscriptions a read of costs is about, as the reads find them
/// (`getCostSubscriptions`): the ones the read reached, else those the connection names, else
/// every subscription the app may see that is not turned off - fifty at most.
async fn cost_subscriptions(
    clouds: &Clouds,
    management: &Management,
    settings: &ConnectionSettings,
    state: &Map<String, Value>,
    budget: &ReadBudget,
) -> Result<Vec<String>, CloudError> {
    let reached: Vec<String> = state
        .get("accounts")
        .and_then(Value::as_array)
        .map(|accounts| {
            accounts
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let mut subscriptions = if !reached.is_empty() {
        reached
    } else {
        let named = split_list(&settings.config_text("subscriptionIds"));
        if !named.is_empty() {
            named
        } else {
            list_subscriptions(clouds, management, budget).await?
        }
    };
    subscriptions.truncate(MAX_SUBSCRIPTIONS);
    Ok(subscriptions)
}

/// `listSubscriptions`: every subscription the app may see that is not disabled or deleted.
async fn list_subscriptions(
    clouds: &Clouds,
    management: &Management,
    budget: &ReadBudget,
) -> Result<Vec<String>, CloudError> {
    let mut url = format!(
        "{}/subscriptions?api-version={SUBSCRIPTIONS_API_VERSION}",
        management.base
    );
    let mut subscriptions = Vec::new();
    for _ in 0..SUBSCRIPTION_MAX_PAGES {
        if budget.spend().is_err() {
            break;
        }
        let response = clouds
            .http
            .get(&url)
            .bearer_auth(&management.token)
            .header(reqwest::header::ACCEPT, "application/json")
            .send()
            .await
            .map_err(|e| CloudError::unreachable("Azure", "subscriptions request", &e))?;
        let status = response.status().as_u16();
        let text = response.text().await.unwrap_or_default();
        if !(200..300).contains(&status) {
            return Err(CloudError::from_status(
                format!("Azure subscriptions request failed with HTTP {status}."),
                status,
                crate::cloud_savings::cloud::scrub(&text, &[&management.token, &management.secret]),
            ));
        }
        let answer: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        for subscription in answer
            .get("value")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice)
        {
            let id = text_of(subscription.get("subscriptionId"));
            let state = text_of(subscription.get("state")).to_lowercase();
            if !id.is_empty() && state != "disabled" && state != "deleted" {
                subscriptions.push(id);
            }
        }
        let next = text_of(answer.get("nextLink"));
        if next.is_empty() || next == url {
            break;
        }
        url = next;
    }
    Ok(subscriptions)
}

/// What a read of Azure's costs is asked for.
#[derive(Debug, Clone, Copy)]
pub struct CostAsk<'a> {
    /// The days asked for.
    pub window: Window,
    /// The days a first read covers: a subscription never read in full goes back as far.
    pub first_read_window: Window,
    /// Only these subscriptions, when the last read put them off.
    pub pending: Option<&'a [String]>,
    /// The resources OneUptime holds: a cost's Region is its resource's.
    pub known: &'a [TaggedResource],
}

/// The Azure connector's `readCosts`: what each subscription costs per day, from Cost
/// Management, one subscription after another at the pace the tenant's quotas allow. A refused
/// credential is the error that fails the read; anything else is the subscriptions' outcome.
pub async fn read_costs(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    state: &Map<String, Value>,
    ask: CostAsk<'_>,
    now: DateTime<Utc>,
    budget: &ReadBudget,
) -> Result<CostsRead, CloudError> {
    let us_government = settings.config_text("cloud") == "usgov";
    let token = crate::cloud_savings::azure::sign_in(clouds, settings, us_government)
        .await
        .map_err(explain_expired_secret)?;
    let management = Management {
        base: clouds.endpoints.azure_management(us_government),
        token,
        secret: settings.secret_text("clientSecret"),
        tenant_key: format!(
            "{}|{}",
            if us_government { "usgov" } else { "public" },
            settings.config_text("tenantId").trim().to_lowercase()
        ),
    };
    let all = cost_subscriptions(clouds, &management, settings, state, budget)
        .await
        .map_err(explain_expired_secret)?;
    let reader = CostReader::new(clouds, management, budget);
    let empty = Map::new();
    let read_at = state
        .get("costAccountsReadAt")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let mut memory = read_memory(state, &all, now);
    let only: Option<Vec<String>> = ask
        .pending
        .map(|pending| pending.iter().map(|id| id.trim().to_lowercase()).collect());
    let listed: Vec<String> = all
        .iter()
        .filter(|id| {
            only.as_ref()
                .is_none_or(|only| only.contains(&id.to_lowercase()))
        })
        .cloned()
        .collect();
    // Of those as little read, one read in parts goes after the others.
    let (whole, in_parts): (Vec<String>, Vec<String>) = listed
        .into_iter()
        .partition(|id| !memory.reads.contains_key(&id.to_lowercase()));
    let subscriptions = order_least_recently_read(
        whole.into_iter().chain(in_parts).collect(),
        |id: &String| {
            read_at
                .get(&id.to_lowercase())
                .and_then(Value::as_str)
                .and_then(parse_time)
        },
    );
    let regions: HashMap<String, String> = ask
        .known
        .iter()
        .filter(|resource| !resource.provider_resource_id.is_empty() && !resource.region.is_empty())
        .map(|resource| {
            (
                resource_key("azure", &resource.provider_resource_id),
                resource.region.clone(),
            )
        })
        .collect();

    let mut result = CostsRead {
        complete: true,
        ..CostsRead::default()
    };
    let mut put_off_until: Option<i64> = None;
    let mut queued = 0usize;
    let mut queued_shares: Vec<f64> = Vec::new();
    let mut actual_read_at: Map<String, Value> = state
        .get("azureActualCostsReadAt")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();

    for subscription_id in subscriptions {
        let key = subscription_id.to_lowercase();
        let queue = |result: &mut CostsRead,
                     queued: &mut usize,
                     queued_shares: &mut Vec<f64>,
                     retry_at_ms: i64,
                     writes: Vec<CostWrite>,
                     read: Option<&ReadProgress>| {
            let mut outcome = queued_outcome(&subscription_id, retry_at_ms, read);
            if !writes.is_empty() {
                outcome.writes = Some(writes);
            }
            result.accounts.push(outcome);
            *queued += 1;
            if let Some(read) = read {
                queued_shares.push(read.share());
            }
        };
        if let Some(until) = put_off_until {
            let kept = memory.reads.get(&key).copied();
            queue(
                &mut result,
                &mut queued,
                &mut queued_shares,
                until,
                Vec::new(),
                kept.as_ref(),
            );
            continue;
        }
        let kept = memory.reads.get(&key).copied();
        let last_actual = actual_read_at
            .get(&key)
            .and_then(Value::as_str)
            .map(str::to_string);
        let read = kept.unwrap_or_else(|| {
            let window = if !read_at.contains_key(&key) || last_actual.is_none() {
                ask.first_read_window
            } else {
                ask.window
            };
            ReadProgress::start(window, is_actual_cost_due(last_actual.as_deref(), now))
        });
        let answer = read_subscription(
            &reader,
            &subscription_id,
            read,
            kept.is_none(),
            memory.query_days.get(&key).copied(),
            &regions,
        )
        .await;
        result.records.extend(answer.records.iter().cloned());

        // Where it got to: one not begun that brought nothing begins afresh.
        let is_done = answer.progress.is_done();
        if is_done || (kept.is_none() && answer.writes.is_empty()) {
            memory.reads.remove(&key);
        } else {
            memory.reads.insert(key.clone(), answer.progress);
        }
        match answer.query_days {
            Some(days) => memory.query_days.insert(key.clone(), days),
            None => memory.query_days.remove(&key),
        };

        if is_done {
            let (window, bases, writes) = describe_writes(&answer.writes, &read, ask.window);
            result.accounts.push(AccountOutcome {
                window,
                bases,
                writes,
                ..AccountOutcome::new(&subscription_id, CostState::Reading, None)
            });
            if read.actual_from.is_some() {
                actual_read_at.insert(key.clone(), json!(iso(now)));
            }
            continue;
        }

        // What it brought in full is written, whatever stopped it.
        let stop = answer
            .stop
            .clone()
            .unwrap_or_else(|| Stop::PutOff(reader.now_ms()));
        let (state_of, message) = match stop {
            Stop::PutOff(until) => {
                put_off_until = Some(until);
                let progress = memory.reads.get(&key).copied();
                queue(
                    &mut result,
                    &mut queued,
                    &mut queued_shares,
                    until,
                    answer.writes.clone(),
                    progress.as_ref(),
                );
                continue;
            }
            Stop::Unreadable(message) => (CostState::Failed, message),
            Stop::Failed(error) => {
                let error = explain_expired_secret(error);
                if error.kind == FailureKind::Authentication {
                    return Err(error);
                }
                describe_cost_failure(&error)
            }
        };
        let mut outcome = AccountOutcome::new(&subscription_id, state_of, Some(&message));
        if !answer.writes.is_empty() {
            outcome.writes = Some(answer.writes.clone());
        }
        result.accounts.push(outcome);
        result.warnings.push(message);
        result.complete = false;
    }

    if let (true, Some(until)) = (queued > 0, put_off_until) {
        result.complete = false;
        let whose = if queued == 1 {
            "subscription's costs are"
        } else {
            "subscriptions' costs are"
        };
        result.warnings.push(format!(
            "Azure Cost Management limits how fast a tenant's costs are read: {queued} {whose} read from {}, at the first read after it.{}",
            iso_ms(until),
            describe_queued_shares(queued, &queued_shares)
        ));
    }

    // Where the read got to: each subscription's read in progress, the days its queries ask
    // for, and when its actual cost was read - a week at most.
    let mut progress = Map::new();
    progress.insert(
        "azureCostReads".to_string(),
        Value::Object(
            memory
                .reads
                .iter()
                .map(|(key, read)| (key.clone(), read.to_json()))
                .collect(),
        ),
    );
    progress.insert(
        "azureCostQueryDays".to_string(),
        Value::Object(
            memory
                .query_days
                .iter()
                .map(|(key, days)| (key.clone(), json!(days)))
                .collect(),
        ),
    );
    progress.insert(
        "azureActualCostsReadAt".to_string(),
        Value::Object(
            actual_read_at
                .into_iter()
                .filter(|(_, at)| {
                    at.as_str().and_then(parse_time).is_some_and(|at| {
                        now - at < ChronoDuration::days(ACTUAL_READ_AT_MEMORY_DAYS)
                    })
                })
                .collect(),
        ),
    );
    result.progress = Some(progress);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud_savings::aws::AwsKeys;
    use axum::body::Bytes;
    use axum::extract::Path;
    use axum::http::StatusCode;
    use axum::routing::any;
    use axum::Router;
    use std::time::Duration;
    use tokio::net::TcpListener;
    use uuid::Uuid;

    fn day(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap_or_default()
    }

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 16, 9, 0, 0)
            .single()
            .unwrap_or_default()
    }

    fn record(currency: &str, amount: f64, in_usd: Option<f64>) -> CostRecord {
        CostRecord {
            account_id: "sub".to_string(),
            day: "2026-12-15".to_string(),
            service: "Virtual Machines".to_string(),
            resource_id: "/subscriptions/sub/vm".to_string(),
            currency: currency.to_string(),
            amount,
            amount_in_usd: in_usd,
            ..CostRecord::default()
        }
    }

    #[test]
    fn a_subscriptions_scope_is_encoded_as_node_encodes_it() {
        assert_eq!(
            subscription_scope("0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0"),
            "/subscriptions/0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0"
        );
        assert_eq!(subscription_scope("a b/c"), "/subscriptions/a%20b%2Fc");
    }

    #[test]
    fn usage_dates_read_as_days() {
        assert_eq!(usage_date(Some(&json!(20261102))), "2026-11-02");
        assert_eq!(usage_date(Some(&json!("20261102"))), "2026-11-02");
        assert_eq!(usage_date(Some(&json!("2026-11"))), "");
        assert_eq!(usage_date(None), "");
    }

    #[test]
    fn actual_cost_is_read_once_a_day() {
        assert!(is_actual_cost_due(None, now()));
        assert!(is_actual_cost_due(Some("2026-12-15T12:00:00.000Z"), now()));
        assert!(!is_actual_cost_due(Some("2026-12-16T00:00:00.000Z"), now()));
    }

    #[test]
    fn merged_records_take_billed_from_actual_and_amortized_and_net_from_amortized() {
        let merged = merge_records(
            &[record("EUR", 9.0, Some(10.0))],
            Some(&[record("EUR", 12.0, Some(13.0))]),
        );
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].amount, 12.0);
        assert_eq!(merged[0].amortized_amount, Some(9.0));
        assert_eq!(merged[0].net_amount, Some(9.0));
        assert_eq!(merged[0].amount_in_usd, Some(13.0));
        assert_eq!(merged[0].amortized_amount_in_usd, Some(10.0));
        // Without actual rows the billed figure is nothing, and has no dollars.
        let amortized_only = merge_records(&[record("EUR", 9.0, Some(10.0))], None);
        assert_eq!(amortized_only[0].amount, 0.0);
        assert_eq!(amortized_only[0].amount_in_usd, None);
        // A read whose dollars are not all there keeps none.
        let partial = merge_records(
            &[
                record("EUR", 9.0, Some(10.0)),
                CostRecord {
                    day: "2026-12-14".to_string(),
                    ..record("EUR", 4.0, None)
                },
            ],
            None,
        );
        assert!(partial.iter().all(|r| r.amortized_amount_in_usd.is_none()));
    }

    #[test]
    fn dollars_are_kept_only_when_they_are_a_conversion() {
        assert!(has_costs_in_usd(&[record("USD", 5.0, None)]));
        assert!(has_costs_in_usd(&[record("EUR", 5.0, Some(5.4))]));
        // The billed figure over again is no conversion.
        assert!(!has_costs_in_usd(&[record("EUR", 5.0, Some(5.0))]));
        assert!(!has_costs_in_usd(&[record("EUR", 5.0, None)]));
        assert!(!has_costs_in_usd(&[record("EUR", 5.0, Some(-5.4))]));
        assert!(!has_costs_in_usd(&[record("EUR", 5.0, Some(0.0))]));
    }

    #[test]
    fn a_kept_read_is_read_back_only_when_it_is_one() {
        let read = ReadProgress {
            start: day(2026, 10, 1),
            end: day(2026, 12, 17),
            amortized_from: day(2026, 12, 1),
            actual_from: Some(day(2026, 12, 17)),
        };
        assert_eq!(ReadProgress::read(&read.to_json(), now()), Some(read));
        assert_eq!(
            read.to_json()["amortizedFrom"],
            json!("2026-12-01T00:00:00.000Z")
        );
        // Done, not midnight, past its days, or too old: begun afresh.
        let done = ReadProgress {
            amortized_from: day(2026, 10, 1),
            actual_from: Some(day(2026, 10, 1)),
            ..read
        };
        assert_eq!(ReadProgress::read(&done.to_json(), now()), None);
        let mut off_midnight = read.to_json();
        off_midnight["start"] = json!("2026-10-01T05:00:00.000Z");
        assert_eq!(ReadProgress::read(&off_midnight, now()), None);
        let mut past = read.to_json();
        past["amortizedFrom"] = json!("2026-12-20T00:00:00.000Z");
        assert_eq!(ReadProgress::read(&past, now()), None);
        let old = ReadProgress {
            start: day(2026, 9, 1),
            end: day(2026, 10, 1),
            amortized_from: day(2026, 9, 15),
            actual_from: None,
        };
        assert_eq!(ReadProgress::read(&old.to_json(), now()), None);
    }

    #[test]
    fn the_newest_days_are_read_first_each_type_in_step() {
        let mut read = ReadProgress::start(
            Window {
                start: day(2026, 10, 1),
                end: day(2026, 12, 17),
            },
            true,
        );
        assert_eq!(read.next_type(), Some(CostType::Amortized));
        read.amortized_from = day(2026, 12, 1);
        assert_eq!(read.next_type(), Some(CostType::Actual));
        read.actual_from = Some(day(2026, 11, 20));
        assert_eq!(read.next_type(), Some(CostType::Amortized));
        assert!((read.share() - (16.0 + 27.0) / (2.0 * 77.0)).abs() < 1e-9);
        read.amortized_from = day(2026, 10, 1);
        read.actual_from = Some(day(2026, 10, 1));
        assert_eq!(read.next_type(), None);
        assert!(read.is_done());
    }

    #[test]
    fn a_slice_is_all_the_days_left_or_a_few_within_one_month() {
        let start = day(2026, 10, 1);
        let from = day(2026, 12, 17);
        assert_eq!(plan_slice(start, from, None), Window { start, end: from });
        assert_eq!(
            plan_slice(start, from, Some(31)),
            Window {
                start: day(2026, 12, 1),
                end: from
            }
        );
        assert_eq!(
            plan_slice(start, day(2026, 12, 1), Some(10)),
            Window {
                start: day(2026, 11, 21),
                end: day(2026, 12, 1)
            }
        );
        assert_eq!(halve_query_days(77), 31);
        assert_eq!(halve_query_days(1), 1);
        assert_eq!(grow_query_days(Some(10)), Some(20));
        assert_eq!(grow_query_days(Some(20)), None);
        assert_eq!(grow_query_days(None), None);
    }

    #[test]
    fn one_write_over_the_read_is_said_as_a_read_was() {
        let read = ReadProgress::start(
            Window {
                start: day(2026, 10, 1),
                end: day(2026, 12, 17),
            },
            false,
        );
        let asked = Window {
            start: day(2026, 12, 9),
            end: day(2026, 12, 17),
        };
        let whole = CostWrite {
            window: Window {
                start: read.start,
                end: read.end,
            },
            bases: Some(vec![CostBasis::Amortized, CostBasis::Net]),
        };
        let (window, bases, writes) = describe_writes(std::slice::from_ref(&whole), &read, asked);
        assert_eq!(window, Some(whole.window));
        assert_eq!(bases, whole.bases);
        assert_eq!(writes, None);
        let parts = vec![
            whole.clone(),
            CostWrite {
                bases: None,
                ..whole
            },
        ];
        let (_, _, writes) = describe_writes(&parts, &read, asked);
        assert_eq!(writes.map(|w| w.len()), Some(2));
    }

    #[test]
    fn queued_subscriptions_say_when_and_how_far() {
        let outcome = queued_outcome("sub-1", 1_797_460_800_000, None);
        assert_eq!(outcome.state, CostState::Queued);
        assert_eq!(
            outcome.retry_at.as_deref(),
            Some("2026-12-16T22:40:00.000Z")
        );
        assert!(outcome
            .message
            .as_deref()
            .is_some_and(|m| m.ends_with("these are read from 2026-12-16T22:40:00.000Z.")));
        assert_eq!(describe_queued_shares(2, &[]), "");
        assert_eq!(
            describe_queued_shares(3, &[0.5, 0.25]),
            " 2 of them are read a few days at a time, each read carrying on where the last stopped: 37% read so far."
        );
    }

    #[test]
    fn failures_say_what_to_do() {
        let refused = CloudError::from_status("no", 403, String::new());
        assert_eq!(describe_cost_failure(&refused).0, CostState::NotAllowed);
        let offer =
            CloudError::from_status("no", 400, "Offer MS-AZR-0044P is not supported".to_string());
        assert_eq!(describe_cost_failure(&offer).0, CostState::NotSetUp);
        let other = CloudError::from_status("Azure cost query failed", 500, String::new());
        assert_eq!(
            describe_cost_failure(&other),
            (CostState::Failed, "Azure cost query failed".to_string())
        );
        let expired = explain_expired_secret(CloudError::from_status(
            "x",
            401,
            "AADSTS7000222: expired".to_string(),
        ));
        assert_eq!(expired.kind, FailureKind::Authentication);
        assert!(expired.message.contains("client secret has expired"));
    }

    #[tokio::test]
    async fn azure_read_costs_discovers_subscriptions_queries_amortized_actual_and_handles_failures(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let app = Router::new()
            .route(
                "/azure-login/{*rest}",
                any(|| async {
                    (
                        StatusCode::OK,
                        json!({"access_token": "az-cost-tok", "expires_in": 3600}).to_string(),
                    )
                }),
            )
            .route(
                "/azure/{*rest}",
                any(|Path(rest): Path<String>, body: Bytes| async move {
                    if rest == "subscriptions" {
                        return (
                            StatusCode::OK,
                            json!({
                                "value": [
                                    {"subscriptionId": "sub-ok", "state": "Enabled"},
                                    {"subscriptionId": "sub-denied", "state": "Enabled"},
                                    {"subscriptionId": "sub-off", "state": "Disabled"}
                                ]
                            })
                            .to_string(),
                        );
                    }
                    if rest.contains("subscriptions/sub-denied/") {
                        return (
                            StatusCode::FORBIDDEN,
                            json!({"error": {"code": "AuthorizationFailed", "message": "Forbidden"}}).to_string(),
                        );
                    }
                    if rest.contains("/providers/Microsoft.CostManagement/query") {
                        let body_s = String::from_utf8_lossy(&body);
                        let amount = if body_s.contains("\"ActualCost\"") { 100.0 } else { 85.0 };
                        return (
                            StatusCode::OK,
                            json!({
                                "properties": {
                                    "columns": [
                                        {"name": "PreTaxCost"},
                                        {"name": "UsageDate"},
                                        {"name": "ServiceName"},
                                        {"name": "ResourceId"},
                                        {"name": "Currency"}
                                    ],
                                    "rows": [[amount, 20261115, "Virtual Machines", "/subscriptions/sub-ok/resourceGroups/rg/providers/Microsoft.Compute/virtualMachines/vm1", "USD"]]
                                }
                            })
                            .to_string(),
                        );
                    }
                    (StatusCode::NOT_FOUND, format!("unmatched {rest}"))
                }),
            );

        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let clouds = Clouds::local(
            &format!("http://{addr}"),
            AwsKeys {
                access_key_id: "AKIA".to_string(),
                secret_access_key: "SECRET".to_string(),
                session_token: None,
            },
        )?;
        let mut config = Map::new();
        config.insert("tenantId".to_string(), json!(Uuid::new_v4().to_string()));
        config.insert(
            "clientId".to_string(),
            json!("11111111-1111-1111-1111-111111111111"),
        );
        let mut secrets = Map::new();
        secrets.insert("clientSecret".to_string(), json!("secret-val"));
        let settings = ConnectionSettings {
            project_id: Uuid::new_v4(),
            connection_id: Uuid::new_v4(),
            provider: "azure".to_string(),
            config,
            secrets,
        };
        let now = DateTime::parse_from_rfc3339("2026-11-16T12:00:00Z")?.with_timezone(&Utc);
        let window = Window {
            start: day(2026, 11, 14),
            end: day(2026, 11, 16),
        };
        let state = Map::new();
        let budget = ReadBudget::new(30, Duration::from_secs(20));
        let res = read_costs(
            &clouds,
            &settings,
            &state,
            CostAsk {
                window,
                first_read_window: window,
                pending: None,
                known: &[],
            },
            now,
            &budget,
        )
        .await
        .map_err(|e| format!("{e:?}"))?;
        assert_eq!(res.accounts.len(), 2);
        assert!(res
            .accounts
            .iter()
            .any(|a| a.account_id == "sub-ok" && a.state == CostState::Reading));
        assert!(res
            .accounts
            .iter()
            .any(|a| a.account_id == "sub-denied" && a.state == CostState::NotAllowed));
        assert!(!res.records.is_empty());

        // Second local server covering cross-host nextLink (Unreadable), single-day > COST_MAX_PAGES (Unreadable), and 429 throttle (PutOff)
        let listener2 = TcpListener::bind("127.0.0.1:0").await?;
        let addr2 = listener2.local_addr()?;
        let base2 = format!("http://{addr2}");
        let base2_srv = base2.clone();
        let page_seq = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let page_seq_srv = std::sync::Arc::clone(&page_seq);
        let app2 = Router::new()
            .route(
                "/azure-login/{*rest}",
                any(|| async {
                    (
                        StatusCode::OK,
                        json!({"access_token": "az-tok-2", "expires_in": 3600}).to_string(),
                    )
                }),
            )
            .route(
                "/azure/{*rest}",
                any(move |Path(rest): Path<String>| {
                    let base2_srv = base2_srv.clone();
                    let page_seq_srv = std::sync::Arc::clone(&page_seq_srv);
                    async move {
                        let ok_headers = [
                            ("x-ms-ratelimit-microsoft.costmanagement-qpu-consumed", "0"),
                            (
                                "x-ms-ratelimit-microsoft.costmanagement-entity-requests-remaining",
                                "100",
                            ),
                            (
                                "x-ms-ratelimit-microsoft.costmanagement-tenant-requests-remaining",
                                "100",
                            ),
                            (
                                "x-ms-ratelimit-microsoft.costmanagement-qpu-remaining",
                                "100",
                            ),
                        ];
                        if rest == "subscriptions" {
                            return (
                                StatusCode::OK,
                                ok_headers,
                                json!({
                                    "value": [
                                        {"subscriptionId": "sub-cross", "state": "Enabled"},
                                        {"subscriptionId": "sub-pages", "state": "Enabled"},
                                        {"subscriptionId": "sub-z-429", "state": "Enabled"}
                                    ]
                                })
                                .to_string(),
                            );
                        }
                        if rest.contains("sub-cross") {
                            return (
                                StatusCode::OK,
                                ok_headers,
                                json!({
                                    "properties": {
                                        "nextLink": "https://evil.other-host.example/page2",
                                        "columns": [
                                            {"name": "PreTaxCost"},
                                            {"name": "UsageDate"},
                                            {"name": "ServiceName"},
                                            {"name": "ResourceId"},
                                            {"name": "Currency"}
                                        ],
                                        "rows": [[10.0, 20261115, "Storage", "/subscriptions/sub-cross/resourceGroups/rg/providers/Microsoft.Storage/storageAccounts/s1", "USD"]]
                                    }
                                })
                                .to_string(),
                            );
                        }
                        if rest.contains("sub-z-429") {
                            return (
                                StatusCode::TOO_MANY_REQUESTS,
                                [
                                    ("retry-after", "120"),
                                    (
                                        "x-ms-ratelimit-microsoft.costmanagement-entity-requests-remaining",
                                        "0",
                                    ),
                                    (
                                        "x-ms-ratelimit-microsoft.costmanagement-tenant-requests-remaining",
                                        "0",
                                    ),
                                    (
                                        "x-ms-ratelimit-microsoft.costmanagement-qpu-remaining",
                                        "0",
                                    ),
                                ],
                                json!({"error": {"code": "429", "message": "Too many requests"}}).to_string(),
                            );
                        }
                        if rest.contains("sub-pages") {
                            let p = page_seq_srv.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                            return (
                                StatusCode::OK,
                                ok_headers,
                                json!({
                                    "properties": {
                                        "nextLink": format!("{base2_srv}/azure/subscriptions/sub-pages/providers/Microsoft.CostManagement/query?api-version=2023-11-01&$skiptoken=next-{p}"),
                                        "columns": [
                                            {"name": "PreTaxCost"},
                                            {"name": "UsageDate"},
                                            {"name": "ServiceName"},
                                            {"name": "ResourceId"},
                                            {"name": "Currency"}
                                        ],
                                        "rows": [[1.0, 20261116, "Storage", "/subscriptions/sub-pages/resourceGroups/rg/providers/Microsoft.Storage/storageAccounts/s1", "USD"]]
                                    }
                                })
                                .to_string(),
                            );
                        }
                        (StatusCode::NOT_FOUND, ok_headers, String::new())
                    }
                }),
            );
        tokio::spawn(async move {
            let _ = axum::serve(listener2, app2).await;
        });
        let clouds2 = Clouds::local(
            &base2,
            AwsKeys {
                access_key_id: "AKIA".to_string(),
                secret_access_key: "SECRET".to_string(),
                session_token: None,
            },
        )?;
        let mut settings2 = settings.clone();
        settings2
            .config
            .insert("tenantId".to_string(), json!(Uuid::new_v4().to_string()));
        let one_day = Window {
            start: day(2026, 11, 15),
            end: day(2026, 11, 16),
        };
        let budget2 = ReadBudget::new(80, Duration::from_secs(20));
        let res2 = read_costs(
            &clouds2,
            &settings2,
            &Map::new(),
            CostAsk {
                window: one_day,
                first_read_window: one_day,
                pending: None,
                known: &[],
            },
            now,
            &budget2,
        )
        .await
        .map_err(|e| format!("{e:?}"))?;
        assert!(res2.accounts.iter().any(|a| a.account_id == "sub-cross"));
        assert!(
            res2.accounts
                .iter()
                .any(|a| a.account_id == "sub-pages" && a.state == CostState::Failed),
            "res2.accounts = {:?}",
            res2.accounts
        );
        // BudgetSpent on a 1-call budget triggers BudgetSpent stop on a fresh tenant
        let mut settings_zero = settings.clone();
        settings_zero
            .config
            .insert("tenantId".to_string(), json!(Uuid::new_v4().to_string()));
        let zero_budget = ReadBudget::new(1, Duration::from_secs(10));
        let _ = read_costs(
            &clouds2,
            &settings_zero,
            &Map::new(),
            CostAsk {
                window: one_day,
                first_read_window: one_day,
                pending: None,
                known: &[],
            },
            now,
            &zero_budget,
        )
        .await;
        Ok(())
    }

    #[tokio::test]
    async fn azure_costs_coverage_push_halving_failures_and_auth_abort(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Pure helpers: describe_writes, describe_cost_failure, halve/grow query_days, is_actual_cost_due
        let w = Window {
            start: day(2026, 11, 1),
            end: day(2026, 11, 5),
        };
        let asked = Window {
            start: day(2026, 11, 2),
            end: day(2026, 11, 5),
        };
        let read = ReadProgress::start(w, true);
        let one_write = vec![CostWrite {
            window: w,
            bases: Some(vec![CostBasis::Amortized]),
        }];
        let (win, bases, writes) = describe_writes(&one_write, &read, asked);
        assert_eq!(win, Some(w));
        assert!(bases.is_some());
        assert!(writes.is_none());
        let two_writes = vec![
            CostWrite {
                window: asked,
                bases: Some(vec![CostBasis::Amortized]),
            },
            CostWrite {
                window: w,
                bases: Some(vec![CostBasis::Billed]),
            },
        ];
        let (_, _, multi) = describe_writes(&two_writes, &read, asked);
        assert_eq!(multi.as_ref().map(Vec::len), Some(2));

        assert_eq!(
            describe_cost_failure(&CloudError::from_status("denied", 403, String::new())).0,
            CostState::NotAllowed
        );
        assert_eq!(
            describe_cost_failure(&CloudError::from_status("missing", 404, String::new())).0,
            CostState::Failed
        );
        assert_eq!(
            describe_cost_failure(&CloudError::from_status(
                "unsupported offer",
                400,
                r#"{"error":{"message":"Invalid query definition: offer type not supported"}}"#
                    .into(),
            ))
            .0,
            CostState::NotSetUp
        );
        assert_eq!(
            describe_cost_failure(&CloudError::from_status("boom", 500, String::new())).0,
            CostState::Failed
        );

        // Mock server exercising multi-day page overflow halving -> growing, 429 with second sub queued, and 401 auth error abort
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let base_srv = format!("http://{addr}");
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let calls_srv = std::sync::Arc::clone(&calls);
        let app = Router::new()
            .route(
                "/azure-login/{*rest}",
                any(|| async {
                    (
                        StatusCode::OK,
                        json!({"access_token": "az-tok-cov", "expires_in": 3600}).to_string(),
                    )
                }),
            )
            .route(
                "/azure/{*rest}",
                any(move |Path(rest): Path<String>, body: axum::body::Bytes| {
                    let calls_srv = std::sync::Arc::clone(&calls_srv);
                    let base_srv = base_srv.clone();
                    async move {
                        let ok_headers = [
                            ("x-ms-ratelimit-microsoft.costmanagement-qpu-consumed", "0"),
                            (
                                "x-ms-ratelimit-microsoft.costmanagement-entity-requests-remaining",
                                "100",
                            ),
                            (
                                "x-ms-ratelimit-microsoft.costmanagement-tenant-requests-remaining",
                                "100",
                            ),
                            (
                                "x-ms-ratelimit-microsoft.costmanagement-qpu-remaining",
                                "100",
                            ),
                        ];
                        if rest == "subscriptions" {
                            return (
                                StatusCode::OK,
                                ok_headers,
                                json!({
                                    "value": [
                                        {"subscriptionId": "sub-halve", "state": "Enabled"},
                                        {"subscriptionId": "sub-wait-1", "state": "Enabled"},
                                        {"subscriptionId": "sub-wait-2", "state": "Enabled"}
                                    ]
                                })
                                .to_string(),
                            );
                        }
                        if rest.contains("sub-auth") {
                            return (
                                StatusCode::UNAUTHORIZED,
                                ok_headers,
                                json!({"error": {"code": "InvalidAuthenticationToken", "message": "AADSTS7000222 expired"}}).to_string(),
                            );
                        }
                        if rest.contains("sub-wait-1") {
                            return (
                                StatusCode::TOO_MANY_REQUESTS,
                                [
                                    ("retry-after", "120"),
                                    (
                                        "x-ms-ratelimit-microsoft.costmanagement-entity-requests-remaining",
                                        "0",
                                    ),
                                    (
                                        "x-ms-ratelimit-microsoft.costmanagement-tenant-requests-remaining",
                                        "0",
                                    ),
                                    (
                                        "x-ms-ratelimit-microsoft.costmanagement-qpu-remaining",
                                        "0",
                                    ),
                                ],
                                json!({"error": {"code": "429", "message": "throttled"}}).to_string(),
                            );
                        }
                        if rest.contains("sub-halve") {
                            let body_s = String::from_utf8_lossy(&body);
                            let n = calls_srv.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                            // First multi-day request overflows COST_MAX_PAGES -> forces halve_query_days
                            if body_s.contains("2026-11-10") && body_s.contains("2026-11-15") && n < 25 {
                                return (
                                    StatusCode::OK,
                                    ok_headers,
                                    json!({
                                        "properties": {
                                            "nextLink": format!("{base_srv}/azure/subscriptions/sub-halve/providers/Microsoft.CostManagement/query?api-version=2023-11-01&$skiptoken=p-{n}"),
                                            "columns": [
                                                {"name": "PreTaxCost"},
                                                {"name": "UsageDate"},
                                                {"name": "ServiceName"},
                                                {"name": "ResourceId"},
                                                {"name": "Currency"}
                                            ],
                                            "rows": [[1.0, 20261115, "VM", "/subscriptions/sub-halve/vm1", "USD"]]
                                        }
                                    })
                                    .to_string(),
                                );
                            }
                            return (
                                StatusCode::OK,
                                ok_headers,
                                json!({
                                    "properties": {
                                        "columns": [
                                            {"name": "PreTaxCost"},
                                            {"name": "UsageDate"},
                                            {"name": "ServiceName"},
                                            {"name": "ResourceId"},
                                            {"name": "Currency"}
                                        ],
                                        "rows": [[5.0, 20261115, "VM", "/subscriptions/sub-halve/vm1", "USD"]]
                                    }
                                })
                                .to_string(),
                            );
                        }
                        (StatusCode::NOT_FOUND, ok_headers, String::new())
                    }
                }),
            );
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let clouds = Clouds::local(
            &format!("http://{addr}"),
            AwsKeys {
                access_key_id: "AKIA".into(),
                secret_access_key: "SECRET".into(),
                session_token: None,
            },
        )?;
        let mut config = Map::new();
        config.insert("tenantId".into(), json!(Uuid::new_v4().to_string()));
        config.insert(
            "clientId".into(),
            json!("11111111-1111-1111-1111-111111111111"),
        );
        let mut secrets = Map::new();
        secrets.insert("clientSecret".into(), json!("secret-val"));
        let settings = ConnectionSettings {
            project_id: Uuid::new_v4(),
            connection_id: Uuid::new_v4(),
            provider: "azure".into(),
            config: config.clone(),
            secrets: secrets.clone(),
        };
        let now = DateTime::parse_from_rfc3339("2026-11-16T12:00:00Z")?.with_timezone(&Utc);
        let window = Window {
            start: day(2026, 11, 10),
            end: day(2026, 11, 16),
        };
        let budget = ReadBudget::new(200, Duration::from_secs(20));
        let res = read_costs(
            &clouds,
            &settings,
            &Map::new(),
            CostAsk {
                window,
                first_read_window: window,
                pending: None,
                known: &[],
            },
            now,
            &budget,
        )
        .await
        .map_err(|e| e.message)?;
        assert_eq!(res.accounts.len(), 3);
        assert!(!res.complete);
        assert!(!res.warnings.is_empty());

        // 401 auth failure bubbles up as Err(Authentication) (fresh tenant avoids previous 429 pacing)
        let mut auth_cfg = config;
        auth_cfg.insert(
            "tenantId".into(),
            json!("bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb"),
        );
        auth_cfg.insert("subscriptionIds".into(), json!("sub-auth"));
        let auth_settings = ConnectionSettings {
            project_id: Uuid::new_v4(),
            connection_id: Uuid::new_v4(),
            provider: "azure".into(),
            config: auth_cfg,
            secrets,
        };
        let err = read_costs(
            &clouds,
            &auth_settings,
            &Map::new(),
            CostAsk {
                window,
                first_read_window: window,
                pending: None,
                known: &[],
            },
            now,
            &budget,
        )
        .await;
        assert!(err.is_err());

        srv.abort();
        Ok(())
    }

    #[tokio::test]
    async fn azure_costs_coverage_push_usd_refusal_memory_pending_and_sub_errors(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Pure helpers: text_of, number_of, is_usd_refused, has_costs_in_usd, read_memory, queued_outcome, describe_queued_shares, grow_query_days
        assert_eq!(text_of(Some(&json!(42))), "42");
        assert_eq!(text_of(Some(&json!(true))), "");
        assert_eq!(number_of(Some(&json!(""))), 0.0);
        assert_eq!(number_of(Some(&json!("12.5"))), 12.5);
        assert_eq!(number_of(Some(&json!(true))), 1.0);
        assert_eq!(number_of(Some(&json!(false))), 0.0);
        assert!(number_of(Some(&json!(null))).is_nan());
        assert!(number_of(Some(&json!([]))).is_nan());

        assert!(is_usd_refused(&QueryError::Cloud(CloudError::from_status(
            "Invalid query",
            400,
            "Column CostUSD is not valid".into(),
        ))));
        assert!(!is_usd_refused(&QueryError::BudgetSpent));
        assert!(!is_usd_refused(&QueryError::Cloud(
            CloudError::from_status("Other", 500, "CostUSD".into(),)
        )));

        let eur_converted = vec![CostRecord {
            currency: "EUR".into(),
            amount: 10.0,
            amount_in_usd: Some(11.0),
            ..CostRecord::default()
        }];
        assert!(has_costs_in_usd(&eur_converted));
        let eur_unconverted = vec![CostRecord {
            currency: "EUR".into(),
            amount: 10.0,
            amount_in_usd: Some(10.0),
            ..CostRecord::default()
        }];
        assert!(!has_costs_in_usd(&eur_unconverted));

        let now = DateTime::parse_from_rfc3339("2026-11-16T12:00:00Z")?.with_timezone(&Utc);
        let w = Window {
            start: day(2026, 11, 1),
            end: day(2026, 11, 16),
        };
        let mut progress = ReadProgress::start(w, true);
        progress.amortized_from = day(2026, 11, 10);
        assert_eq!(progress.next_type(), Some(CostType::Actual));
        let mem_state = Map::from_iter([
            (
                "azureCostReads".into(),
                json!({
                    "sub-keep": progress.to_json(),
                    "sub-gone": progress.to_json(),
                    "sub-bad": "invalid"
                }),
            ),
            (
                "azureCostQueryDays".into(),
                json!({
                    "sub-keep": 7,
                    "sub-gone": 5,
                    "sub-bad": 999
                }),
            ),
        ]);
        let mem = read_memory(&mem_state, &["sub-keep".into()], now);
        assert!(mem.reads.contains_key("sub-keep"));
        assert!(!mem.reads.contains_key("sub-gone"));
        assert_eq!(mem.query_days.get("sub-keep"), Some(&7));
        assert_eq!(grow_query_days(Some(20)), None);
        assert_eq!(grow_query_days(Some(5)), Some(10));

        let q0 = queued_outcome("sub-1", now.timestamp_millis() + 60_000, None);
        assert!(q0.message.as_deref().unwrap_or("").contains("read from"));
        let q1 = queued_outcome("sub-1", now.timestamp_millis() + 60_000, Some(&progress));
        assert!(q1.message.as_deref().unwrap_or("").contains("%"));
        assert_eq!(describe_queued_shares(1, &[]), "");
        assert!(describe_queued_shares(1, &[0.5]).contains("Its costs are"));
        assert!(describe_queued_shares(3, &[0.5, 0.25]).contains("2 of them are"));

        // Local server covering: CostUSD 400 refusal -> fallback without CostUSD, multi-page subscriptions list,
        // non-USD currency conversion, OfferNotSupported 400, 500 failure, pending filter, and known TaggedResource region match
        let sub_list_err = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let sub_list_err_srv = std::sync::Arc::clone(&sub_list_err);
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let base = format!("http://{addr}");
        let next_subs_url = format!("{base}/azure/subscriptions_p2");
        let app = Router::new()
            .route(
                "/azure-login/{*rest}",
                any(|| async {
                    (
                        StatusCode::OK,
                        json!({"access_token": "az-tok-usd", "expires_in": 3600}).to_string(),
                    )
                }),
            )
            .route(
                "/azure/{*rest}",
                any(move |Path(rest): Path<String>, body: axum::body::Bytes| {
                    let sub_list_err_srv = std::sync::Arc::clone(&sub_list_err_srv);
                    let next_subs = next_subs_url.clone();
                    async move {
                        if rest == "subscriptions" {
                            if sub_list_err_srv.load(std::sync::atomic::Ordering::SeqCst) {
                                return (
                                    StatusCode::INTERNAL_SERVER_ERROR,
                                    json!({"error": {"message": "subs fail az-tok-usd"}}).to_string(),
                                );
                            }
                            return (
                                StatusCode::OK,
                                json!({
                                    "value": [
                                        {"subscriptionId": "sub-usd-fallback", "state": "Enabled"},
                                        {"subscriptionId": "sub-disabled", "state": "Disabled"},
                                        {"subscriptionId": "sub-offer", "state": "Enabled"}
                                    ],
                                    "nextLink": next_subs
                                })
                                .to_string(),
                            );
                        }
                        if rest == "subscriptions_p2" {
                            return (
                                StatusCode::OK,
                                json!({
                                    "value": [
                                        {"subscriptionId": "sub-500", "state": "Enabled"}
                                    ]
                                })
                                .to_string(),
                            );
                        }
                        if rest.contains("sub-usd-fallback") {
                            let body_s = String::from_utf8_lossy(&body);
                            if body_s.contains("CostUSD") {
                                return (
                                    StatusCode::BAD_REQUEST,
                                    json!({"error": {"message": "Invalid column CostUSD"}}).to_string(),
                                );
                            }
                            return (
                                StatusCode::OK,
                                json!({
                                    "properties": {
                                        "columns": [
                                            {"name": "Cost"},
                                            {"name": "UsageDate"},
                                            {"name": "ServiceName"},
                                            {"name": "ResourceId"},
                                            {"name": "Currency"}
                                        ],
                                        "rows": [
                                            [15.0, 20261115, "Virtual Machines", "/subscriptions/sub-usd-fallback/resourceGroups/rg/providers/Microsoft.Compute/virtualMachines/vm1", "EUR"],
                                            [0.0, 20261115, "Virtual Machines", "/subscriptions/sub-usd-fallback/vm0", "EUR"]
                                        ]
                                    }
                                })
                                .to_string(),
                            );
                        }
                        if rest.contains("sub-offer") {
                            return (
                                StatusCode::BAD_REQUEST,
                                json!({"error": {"message": "Offer MS-AZR-0044P is not supported"}})
                                    .to_string(),
                            );
                        }
                        if rest.contains("sub-500") {
                            return (
                                StatusCode::INTERNAL_SERVER_ERROR,
                                json!({"error": {"message": "Cost backend failure"}}).to_string(),
                            );
                        }
                        (StatusCode::NOT_FOUND, String::new())
                    }
                }),
            );
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let clouds = Clouds::local(
            &base,
            AwsKeys {
                access_key_id: "AKIA".into(),
                secret_access_key: "SECRET".into(),
                session_token: None,
            },
        )?;
        let settings = ConnectionSettings {
            project_id: Uuid::new_v4(),
            connection_id: Uuid::new_v4(),
            provider: "azure".into(),
            config: Map::from_iter([
                ("tenantId".into(), json!(Uuid::new_v4().to_string())),
                (
                    "clientId".into(),
                    json!("11111111-1111-1111-1111-111111111111"),
                ),
            ]),
            secrets: Map::from_iter([("clientSecret".into(), json!("secret-usd"))]),
        };
        let known = vec![TaggedResource {
            provider_resource_id:
                "/subscriptions/sub-usd-fallback/resourceGroups/rg/providers/Microsoft.Compute/virtualMachines/vm1"
                    .into(),
            tags: std::collections::BTreeMap::new(),
            region: "eastus".into(),
            account_id: "sub-usd-fallback".into(),
            is_live: true,
        }];
        let one_day = Window {
            start: day(2026, 11, 15),
            end: day(2026, 11, 16),
        };
        let prev_state = Map::from_iter([
            (
                "azureActualCostReadAt".into(),
                json!({
                    "sub-usd-fallback": "2026-11-16T11:00:00Z",
                    "sub-stale": "2026-11-01T00:00:00Z"
                }),
            ),
            ("azureCostQueryDays".into(), json!({"sub-usd-fallback": 1})),
        ]);
        let budget = ReadBudget::new(100, Duration::from_secs(20));
        let res = read_costs(
            &clouds,
            &settings,
            &prev_state,
            CostAsk {
                window: one_day,
                first_read_window: one_day,
                pending: None,
                known: &known,
            },
            now,
            &budget,
        )
        .await
        .map_err(|e| e.message)?;
        assert_eq!(res.accounts.len(), 3);
        assert!(res
            .records
            .iter()
            .any(|r| r.region == "eastus" && r.currency == "EUR" && r.amount_in_usd.is_none()));
        assert!(res
            .accounts
            .iter()
            .any(|a| a.account_id == "sub-offer" && a.state == CostState::NotSetUp));
        assert!(res
            .accounts
            .iter()
            .any(|a| a.account_id == "sub-500" && a.state == CostState::Failed));

        // Pending filter reads only listed pending subscription
        let pending = vec!["sub-usd-fallback".to_string()];
        let next_map = res.progress.clone().unwrap_or_default();
        let res_pending = read_costs(
            &clouds,
            &settings,
            &next_map,
            CostAsk {
                window: one_day,
                first_read_window: one_day,
                pending: Some(&pending),
                known: &known,
            },
            now,
            &budget,
        )
        .await
        .map_err(|e| e.message)?;
        assert_eq!(res_pending.accounts.len(), 1);

        // Subscriptions listing 500 bubbles error when state has no accounts
        sub_list_err.store(true, std::sync::atomic::Ordering::SeqCst);
        let sub_err = read_costs(
            &clouds,
            &settings,
            &Map::new(),
            CostAsk {
                window: one_day,
                first_read_window: one_day,
                pending: None,
                known: &[],
            },
            now,
            &budget,
        )
        .await;
        assert!(sub_err.is_err());

        srv.abort();
        Ok(())
    }
}
