//! ONE CLOUD'S USAGE, READ AND KEPT (Node's `Common/Server/Utils/OpenStack/OpenStackUsageRefresh.ts`).
//!
//! Every quarter of an hour, what each project holds now, multiplied by the time since the last
//! reading, is added to its month. At each midnight, each project's month so far is kept as that
//! day's row, which is what a day's own hours and the same day last month are taken from. Then
//! what the Spend page says is worked out from those rows and kept in one column.
//!
//! The reads and the save are `OpenStack:RefreshUsage`'s. What Node worked out between them is
//! here, step by step in the order Node read: [`months_to_read`], then [`comparison_step`] (and
//! [`comparison_of`] of the two days it names), then [`reused_waste`] (else
//! [`crate::waste::read_waste`] of what was read), and [`refresh_reading`] of all of it, which
//! says what to write and what the cloud's snapshot is now.
//!
//! The parts of the last snapshot a reading carries on (its days, months, coverage, comparison
//! and waste) are read from it as Node read them, as it was kept, whatever version wrote it.

use crate::capacity::js_max;
use crate::js::{is_truthy, iso};
use crate::price_list::{usage_cost, PriceList};
use crate::spend::{
    add_spend_coverage, month_start, price_list_key, project_cost, same_day_last_month,
    spend_project_read, spend_summary, CostSource, ProjectNames, ProjectReadInputs, RatedPeriod,
    SpendComparison, SpendCoverage, SpendDay, SpendProject, SpendProjectRead, SpendSummary,
    DAYS_KEPT, MONTHS_KEPT,
};
use crate::usage::{
    apply_usage_reading, project_holdings, sum_usage_quantities, usage_day, usage_interval,
    usage_month, usage_totals, AppliedReading, ProjectHolding, UsageByPeriod, UsageQuantities,
    UsageRows, UsageTotals,
};
use crate::waste::{fact_time, WASTE_EVERY_MINUTES};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_kubernetes::js_builtins::{
    compare_code_units, serialize_number, serialize_optional_number, value_to_number, JsRecord,
};
use serde::Serialize;
use serde_json::{json, Map, Value};

/// A project's row of the inventory, as a reading names it (`OpenStackUsageProjectRow`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UsageProjectRow {
    /// Its id in Keystone.
    pub open_stack_project_id: String,
    /// Its name.
    pub name: Option<String>,
    /// Its domain.
    pub domain_id: Option<String>,
    /// What CloudKitty rated it, by period, where a probe has read that.
    pub rated: JsRecord<RatedPeriod>,
}

/// A domain's row (`OpenStackUsageDomainRow`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UsageDomainRow {
    /// Its id in Keystone.
    pub domain_id: String,
    /// Its name.
    pub name: Option<String>,
}

/// One project's row of one period, as kept (`OpenStackUsagePeriodRow`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UsagePeriodRow {
    /// The project.
    pub open_stack_project_id: String,
    /// What it was last known by.
    pub name: Option<String>,
    /// Its domain.
    pub domain_id: Option<String>,
    /// Its domain's name.
    pub domain_name: Option<String>,
    /// What it used in the period.
    pub quantities: UsageQuantities,
}

/// One row a reading writes (`OpenStackUsageRowWrite`), as `jsonb_to_recordset` reads it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageRowWrite {
    /// The project.
    pub open_stack_project_id: String,
    /// Its period: `YYYY-MM`, or `YYYY-MM-DD` for a day.
    pub period: String,
    /// Its name.
    pub name: Option<String>,
    /// Its domain.
    pub domain_id: Option<String>,
    /// Its domain's name.
    pub domain_name: Option<String>,
    /// What it used.
    pub quantities: UsageQuantities,
    /// vCPU-hours.
    #[serde(serialize_with = "serialize_number")]
    pub vcpu_hours: f64,
    /// Memory GB-hours.
    #[serde(serialize_with = "serialize_number")]
    pub memory_gb_hours: f64,
    /// Volume GB-hours.
    #[serde(serialize_with = "serialize_number")]
    pub volume_gb_hours: f64,
    /// Floating IP hours.
    #[serde(serialize_with = "serialize_number")]
    pub floating_ip_hours: f64,
    /// What it cost.
    #[serde(serialize_with = "serialize_optional_number")]
    pub estimated_cost: Option<f64>,
    /// What last month cost.
    #[serde(serialize_with = "serialize_optional_number")]
    pub last_month_cost: Option<f64>,
    /// What this month is on course for.
    #[serde(serialize_with = "serialize_optional_number")]
    pub on_course_for: Option<f64>,
    /// How much more than last month.
    #[serde(serialize_with = "serialize_optional_number")]
    pub growth: Option<f64>,
    /// Where its cost came from.
    pub cost_source: Option<CostSource>,
    /// Lines with no price.
    pub unpriced_line_count: Option<usize>,
    /// What the Spend page sorts it by.
    #[serde(serialize_with = "serialize_number")]
    pub sort_value: f64,
}

/// `readOpenStackSpendSnapshot`: the cloud's last snapshot, when it is one: an object with a
/// `readAt` and a `month` of text. Anything else an older version left is no snapshot.
pub fn read_spend_snapshot(value: Option<&Value>) -> Option<&Value> {
    value.filter(|value| {
        value.is_object()
            && value.get("readAt").is_some_and(Value::is_string)
            && value.get("month").is_some_and(Value::is_string)
    })
}

/// `getPreviousMonth`.
fn previous_month(now: DateTime<Utc>) -> String {
    usage_month(month_start(now, -1))
}

/// `previous?.month`.
fn month_of(previous: Option<&Value>) -> Option<&str> {
    previous
        .and_then(|previous| previous.get("month"))
        .and_then(Value::as_str)
}

/// The months a reading reads, in the order Node read them: this one, the last one for comparing
/// against, and whichever a day it finishes falls in.
pub fn months_to_read(last_read_at: Option<DateTime<Utc>>, now: DateTime<Utc>) -> Vec<String> {
    let interval = usage_interval(last_read_at, now);
    let mut months: Vec<String> = Vec::new();
    let mut add = |month: &str| {
        if !months.iter().any(|known| known == month) {
            months.push(month.to_string());
        }
    };
    add(&usage_month(now));
    add(&previous_month(now));
    for slice in &interval.slices {
        add(&slice.month);
    }
    if let Some(day) = &interval.closes_day {
        add(day.get(..7).unwrap_or(day));
    }
    months
}

/// The two days a comparison reads, and the price list it is priced by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComparisonDays {
    /// This month through this day: yesterday.
    pub through_day: String,
    /// The same day last month, read first.
    pub last_month_through_day: String,
    /// The price list, as `getOpenStackPriceListKey` writes it.
    pub price_list_key: String,
}

/// What `getComparison` does this reading.
#[derive(Debug, Clone, PartialEq)]
pub enum ComparisonStep {
    /// A month's first day has no full day yet: none.
    NoFullDay,
    /// The last snapshot's is still this one: through the same day, at the same prices.
    Reuse(Value),
    /// Read the two days' rows: last month's first, and this month's only when it has some.
    Read(ComparisonDays),
}

/// `getComparison`, up to its reads: this month's full days against the same days last month, at
/// today's prices. That takes reading two days' rows, which on a large cloud is worth doing once
/// a day, and again if a price changes.
pub fn comparison_step(
    previous: Option<&Value>,
    price_list: Option<&PriceList>,
    now: DateTime<Utc>,
) -> ComparisonStep {
    let yesterday = now - ChronoDuration::days(1);
    if usage_month(yesterday) != usage_month(now) {
        return ComparisonStep::NoFullDay;
    }
    let through_day = usage_day(yesterday);
    let price_list_key = price_list_key(price_list);
    if let Some(comparison) = previous.and_then(|previous| previous.get("comparison")) {
        let says =
            |name: &str, value: &str| comparison.get(name).and_then(Value::as_str) == Some(value);
        if says("throughDay", &through_day) && says("priceListKey", &price_list_key) {
            return ComparisonStep::Reuse(comparison.clone());
        }
    }
    let last_month_through_day =
        same_day_last_month(&through_day).unwrap_or_else(|| through_day.clone());
    ComparisonStep::Read(ComparisonDays {
        through_day,
        last_month_through_day,
        price_list_key,
    })
}

/// `read(period)` of `getComparison`: a day's rows summed, `None` when it has none.
pub fn day_quantities(rows: &[UsagePeriodRow]) -> Option<UsageQuantities> {
    (!rows.is_empty()).then(|| sum_usage_quantities(rows.iter().map(|row| &row.quantities)))
}

/// `getComparison` of the two days read, each with rows.
pub fn comparison_of(
    days: &ComparisonDays,
    this_month: &UsageQuantities,
    last_month: &UsageQuantities,
    price_list: Option<&PriceList>,
) -> SpendComparison {
    SpendComparison {
        through_day: days.through_day.clone(),
        last_month_through_day: days.last_month_through_day.clone(),
        this_month: usage_cost(this_month, price_list).amount,
        last_month: usage_cost(last_month, price_list).amount,
        this_month_vcpu_hours: usage_totals(this_month).vcpu_hours,
        last_month_vcpu_hours: usage_totals(last_month).vcpu_hours,
        price_list_key: days.price_list_key.clone(),
    }
}

/// What a comparison that could not be read leaves: the last one (`previous?.comparison ?? null`).
pub fn comparison_on_failure(previous: Option<&Value>) -> Value {
    previous
        .and_then(|previous| previous.get("comparison"))
        .cloned()
        .unwrap_or(Value::Null)
}

/// `isDue` of a time as a snapshot kept it, whatever form it came in.
fn is_due(last_at: Option<&Value>, every_minutes: i64, now: DateTime<Utc>) -> bool {
    let now = now.timestamp_millis() as f64;
    fact_time(last_at.filter(|value| is_truthy(value)))
        .is_none_or(|last| now - last >= (every_minutes * 60_000) as f64)
}

/// `getWaste`'s first step: the last snapshot's findings and when they were read, while they
/// are under an hour old. `None` when the rules are to run.
pub fn reused_waste(previous: Option<&Value>, now: DateTime<Utc>) -> Option<(Value, Value)> {
    let previous = previous?;
    let waste = previous.get("waste").filter(|waste| is_truthy(waste))?;
    let read_at = previous.get("wasteReadAt");
    if is_due(read_at, WASTE_EVERY_MINUTES, now) {
        return None;
    }
    Some((waste.clone(), read_at.cloned().unwrap_or(Value::Null)))
}

/// What a run of the rules that failed leaves: what was last found.
pub fn waste_on_failure(previous: Option<&Value>) -> (Value, Value) {
    let kept = |name: &str| {
        previous
            .and_then(|previous| previous.get(name))
            .cloned()
            .unwrap_or(Value::Null)
    };
    (kept("waste"), kept("wasteReadAt"))
}

/// Whether a reading saved removes what's older than anyone reads: on its first of a day.
pub fn deletes_old_rows(last_read_at: Option<DateTime<Utc>>, now: DateTime<Utc>) -> bool {
    last_read_at.is_none_or(|last| usage_day(last) != usage_day(now))
}

/// What a reading read, to work out what it writes (`OpenStackUsageRefresh.refresh`).
#[derive(Debug, Clone)]
pub struct RefreshInputs<'a> {
    /// When this cloud was read up to.
    pub last_read_at: Option<DateTime<Utc>>,
    /// Its last snapshot ([`read_spend_snapshot`]).
    pub previous: Option<&'a Value>,
    /// Its price list.
    pub price_list: Option<&'a PriceList>,
    /// Now.
    pub now: DateTime<Utc>,
    /// What its projects hold now.
    pub usage_rows: &'a UsageRows,
    /// Its projects' rows.
    pub projects: &'a [UsageProjectRow],
    /// Its domains' rows.
    pub domains: &'a [UsageDomainRow],
    /// The rows of each of [`months_to_read`], in that order.
    pub stored: &'a [(String, Vec<UsagePeriodRow>)],
    /// What the comparison came to: [`comparison_step`]'s answer.
    pub comparison: Value,
    /// The findings of what could be reclaimed, and when they were read.
    pub waste: (Value, Value),
}

/// What a reading comes to.
#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    /// The rows to write, this month's first.
    pub writes: Vec<UsageRowWrite>,
    /// What the Spend page reads, kept on the cloud.
    pub snapshot: Value,
    /// The cloud's month, as the budgets read it.
    pub summary: SpendSummary,
    /// Each project's row of this month, for what the budgets read.
    pub projects: Vec<SpendProject>,
}

/// `map.set(key, value)` of a `Map` kept as a list: a key set again keeps its place.
fn set_in<V>(entries: &mut Vec<(String, V)>, key: &str, value: V) {
    match entries.iter_mut().find(|(known, _)| known == key) {
        Some(entry) => entry.1 = value,
        None => entries.push((key.to_string(), value)),
    }
}

/// `map.get(key)` of a `Map` kept as a list.
fn get_in<'a, V>(entries: &'a [(String, V)], key: &str) -> Option<&'a V> {
    entries
        .iter()
        .find(|(known, _)| known == key)
        .map(|(_, value)| value)
}

/// What the last snapshot's `monthAtLastMidnight` is, or what this reading's last midnight made it.
#[derive(Debug, Clone)]
enum Midnight {
    /// As the snapshot kept it.
    Kept(Value),
    /// As a day this reading closed left it.
    Read(UsageTotals),
}

impl Midnight {
    /// `before ? before[key] : 0`, as a number of a subtraction.
    fn of(&self, key: &str, read: impl Fn(&UsageTotals) -> f64) -> f64 {
        match self {
            Midnight::Read(totals) => read(totals),
            Midnight::Kept(value) if is_truthy(value) => value
                .as_object()
                .and_then(|record| record.get(key))
                .map_or(f64::NAN, value_to_number),
            Midnight::Kept(_) => 0.0,
        }
    }

    fn to_value(&self) -> Value {
        match self {
            Midnight::Kept(value) => value.clone(),
            Midnight::Read(totals) => serde_json::to_value(totals).unwrap_or(Value::Null),
        }
    }
}

/// `getOpenStackSpendDay` of a midnight that may be one the snapshot kept.
fn spend_day_since(day: &str, at_midnight: &UsageTotals, before: Option<&Midnight>) -> SpendDay {
    let since = |key: &str, read: fn(&UsageTotals) -> f64| {
        js_max(
            0.0,
            read(at_midnight) - before.map_or(0.0, |before| before.of(key, read)),
        )
    };
    SpendDay {
        day: day.to_string(),
        vcpu_hours: since("vcpuHours", |totals| totals.vcpu_hours),
        memory_gb_hours: since("memoryGbHours", |totals| totals.memory_gb_hours),
        volume_gb_hours: since("volumeGbHours", |totals| totals.volume_gb_hours),
        floating_ip_hours: since("floatingIpHours", |totals| totals.floating_ip_hours),
    }
}

/// `[...(previous?.<name> || [])]`: a list the snapshot kept. One that is no list was never
/// written by any version, and reads as none.
fn kept_list(previous: Option<&Value>, name: &str) -> Vec<Value> {
    previous
        .and_then(|previous| previous.get(name))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// The snapshot's coverage of a period, read as `addOpenStackSpendCoverage` reads it.
fn kept_coverage(value: Option<&Value>) -> Option<SpendCoverage> {
    value
        .filter(|value| value.is_object())
        .and_then(|value| serde_json::from_value(value.clone()).ok())
}

struct SnapshotHistory {
    days: Vec<Value>,
    months: Vec<Value>,
    month_at_last_midnight: Option<Midnight>,
}

fn compute_snapshot_coverage(
    inputs: &RefreshInputs<'_>,
    this_month: &str,
    last_month: &str,
    applied: &AppliedReading,
    not_counted_hours: f64,
) -> (SpendCoverage, Option<Value>) {
    let previous = inputs.previous;
    let previous_month_read = month_of(previous);
    let is_same_month = previous_month_read == Some(this_month);
    let month_start = month_start(inputs.now, 0);
    let counted_from = inputs
        .last_read_at
        .filter(|last| *last > month_start)
        .unwrap_or(month_start);
    let previous_coverage = kept_coverage(previous.and_then(|previous| previous.get("coverage")));
    let coverage = add_spend_coverage(
        if is_same_month {
            previous_coverage.as_ref()
        } else {
            None
        },
        applied.counted_hours(this_month),
        not_counted_hours,
        counted_from,
    );
    // A month that has just ended keeps what its last reading added to it.
    let last_month_coverage: Option<Value> = if is_same_month {
        previous.and_then(|previous| previous.get("lastMonthCoverage").cloned())
    } else if previous_month_read == Some(last_month) {
        Some(
            serde_json::to_value(add_spend_coverage(
                previous_coverage.as_ref(),
                applied.counted_hours(last_month),
                0.0,
                inputs.last_read_at.unwrap_or(month_start),
            ))
            .unwrap_or(Value::Null),
        )
    } else {
        Some(Value::Null)
    };
    (coverage, last_month_coverage)
}

fn compute_snapshot_history(
    previous: Option<&Value>,
    this_month: &str,
    applied: &AppliedReading,
    price_list: Option<&PriceList>,
) -> SnapshotHistory {
    let previous_month_read = month_of(previous);
    let mut days = kept_list(previous, "days");
    let mut months_kept = kept_list(previous, "months");
    let mut month_at_last_midnight: Option<Midnight> = previous
        .and_then(|previous| previous.get("monthAtLastMidnight"))
        .filter(|value| !value.is_null())
        .map(|value| Midnight::Kept(value.clone()));
    let mut month_of_midnight: Option<String> = previous_month_read.map(str::to_string);
    let mut closed: Vec<&(String, Vec<(String, UsageQuantities)>)> =
        applied.closed_days.iter().collect();
    closed.sort_by(|first, second| compare_code_units(&first.0, &second.0));
    for (day, rows) in closed {
        let month = day.get(..7).unwrap_or(day).to_string();
        let at_midnight = usage_totals(&sum_usage_quantities(
            rows.iter().map(|(_, quantities)| quantities),
        ));
        let before = if month_of_midnight.as_deref() == Some(month.as_str()) {
            month_at_last_midnight.as_ref()
        } else {
            None
        };
        days.push(
            serde_json::to_value(spend_day_since(day, &at_midnight, before)).unwrap_or(Value::Null),
        );
        month_at_last_midnight = Some(Midnight::Read(at_midnight));
        month_of_midnight = Some(month);
    }
    // A month that has ended has its whole figures now, and a new month starts counting from
    // nothing.
    let empty: Vec<(String, UsageQuantities)> = Vec::new();
    if let Some(ended_month) = previous_month_read.filter(|month| *month != this_month) {
        let ended = applied.month(ended_month).unwrap_or(&empty);
        let quantities = sum_usage_quantities(ended.iter().map(|(_, quantities)| quantities));
        let cost = usage_cost(&quantities, price_list);
        months_kept.retain(|entry| entry.get("month").and_then(Value::as_str) != Some(ended_month));
        let mut entry = Map::new();
        entry.insert("month".to_string(), json!(ended_month));
        entry.insert(
            "amount".to_string(),
            cost.amount.map_or(Value::Null, |amount| {
                serde_json::to_value(crate::usage::Number(amount)).unwrap_or(Value::Null)
            }),
        );
        if let Ok(Value::Object(totals)) = serde_json::to_value(usage_totals(&quantities)) {
            entry.extend(totals);
        }
        months_kept.push(Value::Object(entry));
        month_at_last_midnight = None;
    }
    let keep_last = |mut list: Vec<Value>, kept: usize| {
        let from = list.len().saturating_sub(kept);
        list.drain(..from);
        list
    };
    SnapshotHistory {
        days: keep_last(days, DAYS_KEPT),
        months: keep_last(months_kept, MONTHS_KEPT),
        month_at_last_midnight,
    }
}

/// `OpenStackUsageRefresh.refresh` of what was read: the rows to write and the snapshot to keep.
pub fn refresh_reading(inputs: &RefreshInputs<'_>) -> Reading {
    let now = inputs.now;
    let price_list = inputs.price_list;
    let this_month = usage_month(now);
    let last_month = previous_month(now);

    let holdings = project_holdings(inputs.usage_rows);
    let mut holding_of: Vec<(String, &ProjectHolding)> = Vec::new();
    for holding in &holdings {
        set_in(&mut holding_of, &holding.open_stack_project_id, holding);
    }
    let mut project_rows: Vec<(String, &UsageProjectRow)> = Vec::new();
    for row in inputs.projects {
        set_in(&mut project_rows, &row.open_stack_project_id, row);
    }
    let mut domain_names: Vec<(String, Option<&str>)> = Vec::new();
    for row in inputs.domains {
        set_in(&mut domain_names, &row.domain_id, row.name.as_deref());
    }

    let interval = usage_interval(inputs.last_read_at, now);

    let mut stored: Vec<(String, Vec<(String, &UsagePeriodRow)>)> = Vec::new();
    for (month, rows) in inputs.stored {
        let mut by_id: Vec<(String, &UsagePeriodRow)> = Vec::new();
        for row in rows {
            set_in(&mut by_id, &row.open_stack_project_id, row);
        }
        set_in(&mut stored, month, by_id);
    }
    let months: UsageByPeriod = stored
        .iter()
        .map(|(month, rows)| {
            (
                month.clone(),
                rows.iter()
                    .map(|(id, row)| (id.clone(), row.quantities.clone()))
                    .collect(),
            )
        })
        .collect();
    let stored_row = |month: &str, id: &str| -> Option<&UsagePeriodRow> {
        get_in(&stored, month).and_then(|rows| get_in(rows, id).copied())
    };

    let applied = apply_usage_reading(&months, &holdings, &interval);
    let empty: Vec<(String, UsageQuantities)> = Vec::new();
    let last_month_rows = applied.month(&last_month).unwrap_or(&empty);
    let this_month_rows = applied.month(&this_month).unwrap_or(&empty);
    let is_last_month_read = !last_month_rows.is_empty();

    // A project used last month shows this month too, as having used nothing yet.
    let mut project_ids: Vec<&str> = Vec::new();
    for id in this_month_rows
        .iter()
        .map(|(id, _)| id.as_str())
        .chain(holding_of.iter().map(|(id, _)| id.as_str()))
        .chain(last_month_rows.iter().map(|(id, _)| id.as_str()))
    {
        if !project_ids.contains(&id) {
            project_ids.push(id);
        }
    }

    // A project that has since been deleted keeps what it was last known by.
    let names_of = |id: &str| -> ProjectNames {
        let row = get_in(&project_rows, id).copied();
        let kept = stored_row(&this_month, id).or_else(|| stored_row(&last_month, id));
        let domain_id = row
            .and_then(|row| row.domain_id.clone())
            .or_else(|| kept.and_then(|kept| kept.domain_id.clone()));
        let domain_name = domain_id
            .as_deref()
            .filter(|id| !id.is_empty())
            .and_then(|id| get_in(&domain_names, id).copied().flatten())
            .map(str::to_string)
            .or_else(|| kept.and_then(|kept| kept.domain_name.clone()));
        ProjectNames {
            name: row
                .and_then(|row| row.name.clone())
                .or_else(|| kept.and_then(|kept| kept.name.clone())),
            domain_id,
            domain_name,
        }
    };
    let no_rating = JsRecord::new();
    let rated_of = |id: &str| -> &JsRecord<RatedPeriod> {
        get_in(&project_rows, id).map_or(&no_rating, |row| &row.rated)
    };

    let mut reads: Vec<SpendProjectRead> = Vec::new();
    let mut writes: Vec<UsageRowWrite> = Vec::new();
    let nothing = UsageQuantities::default();
    for id in &project_ids {
        let quantities = get_in(this_month_rows, id).unwrap_or(&nothing);
        let read = spend_project_read(&ProjectReadInputs {
            open_stack_project_id: id,
            names: names_of(id),
            quantities,
            last_month_quantities: get_in(last_month_rows, id).unwrap_or(&nothing),
            holding: get_in(&holding_of, id).copied(),
            price_list,
            rated: rated_of(id),
            this_month: &this_month,
            last_month: &last_month,
            is_last_month_read,
            now,
        });
        writes.push(UsageRowWrite {
            open_stack_project_id: (*id).to_string(),
            period: this_month.clone(),
            name: read.project.name.clone(),
            domain_id: read.project.domain_id.clone(),
            domain_name: read.project.domain_name.clone(),
            quantities: quantities.clone(),
            vcpu_hours: read.totals.vcpu_hours,
            memory_gb_hours: read.totals.memory_gb_hours,
            volume_gb_hours: read.totals.volume_gb_hours,
            floating_ip_hours: read.totals.floating_ip_hours,
            estimated_cost: read.cost.amount,
            last_month_cost: read.last_month_cost.amount,
            on_course_for: read.project.on_course_for,
            growth: read.project.growth,
            cost_source: read.cost.source,
            unpriced_line_count: Some(read.cost.unpriced_line_count),
            sort_value: read.cost.amount.unwrap_or(read.totals.vcpu_hours),
        });
        reads.push(read);
    }

    // Any other month a reading added to: the last hours of a month that ended since the last
    // reading, which then keeps what they came to at today's prices.
    for (month, rows) in &applied.months {
        let is_touched = interval.slices.iter().any(|slice| slice.month == *month);
        if *month == this_month || !is_touched {
            continue;
        }
        for (id, quantities) in rows {
            let totals = usage_totals(quantities);
            let kept = stored_row(month, id);
            let names = names_of(id);
            let cost = project_cost(quantities, price_list, rated_of(id).get(month));
            writes.push(UsageRowWrite {
                open_stack_project_id: id.clone(),
                period: month.clone(),
                name: names
                    .name
                    .or_else(|| kept.and_then(|kept| kept.name.clone())),
                domain_id: names
                    .domain_id
                    .or_else(|| kept.and_then(|kept| kept.domain_id.clone())),
                domain_name: names
                    .domain_name
                    .or_else(|| kept.and_then(|kept| kept.domain_name.clone())),
                quantities: quantities.clone(),
                vcpu_hours: totals.vcpu_hours,
                memory_gb_hours: totals.memory_gb_hours,
                volume_gb_hours: totals.volume_gb_hours,
                floating_ip_hours: totals.floating_ip_hours,
                estimated_cost: cost.amount,
                last_month_cost: None,
                on_course_for: None,
                growth: None,
                cost_source: cost.source,
                unpriced_line_count: Some(cost.unpriced_line_count),
                sort_value: cost.amount.unwrap_or(totals.vcpu_hours),
            });
        }
    }

    for (day, rows) in &applied.closed_days {
        for (id, quantities) in rows {
            let totals = usage_totals(quantities);
            let names = names_of(id);
            writes.push(UsageRowWrite {
                open_stack_project_id: id.clone(),
                period: day.clone(),
                name: names.name,
                domain_id: names.domain_id,
                domain_name: names.domain_name,
                quantities: quantities.clone(),
                vcpu_hours: totals.vcpu_hours,
                memory_gb_hours: totals.memory_gb_hours,
                volume_gb_hours: totals.volume_gb_hours,
                floating_ip_hours: totals.floating_ip_hours,
                estimated_cost: None,
                last_month_cost: None,
                on_course_for: None,
                growth: None,
                cost_source: None,
                unpriced_line_count: None,
                sort_value: totals.vcpu_hours,
            });
        }
    }

    let summary = spend_summary(
        &reads,
        this_month_rows.iter().map(|(_, quantities)| quantities),
        last_month_rows.iter().map(|(_, quantities)| quantities),
        price_list,
        is_last_month_read,
    );
    let (coverage, last_month_coverage) = compute_snapshot_coverage(
        inputs,
        &this_month,
        &last_month,
        &applied,
        interval.not_counted_hours,
    );
    let history = compute_snapshot_history(inputs.previous, &this_month, &applied, price_list);

    let mut snapshot = Map::new();
    snapshot.insert("readAt".to_string(), json!(iso(now)));
    snapshot.insert("month".to_string(), json!(this_month));
    if let Ok(Value::Object(summary)) = serde_json::to_value(&summary) {
        snapshot.extend(summary);
    }
    snapshot.insert("comparison".to_string(), inputs.comparison.clone());
    snapshot.insert(
        "coverage".to_string(),
        serde_json::to_value(&coverage).unwrap_or(Value::Null),
    );
    if let Some(last_month_coverage) = last_month_coverage {
        snapshot.insert("lastMonthCoverage".to_string(), last_month_coverage);
    }
    snapshot.insert("days".to_string(), Value::Array(history.days));
    snapshot.insert("months".to_string(), Value::Array(history.months));
    snapshot.insert(
        "monthAtLastMidnight".to_string(),
        history
            .month_at_last_midnight
            .map_or(Value::Null, |midnight| midnight.to_value()),
    );
    snapshot.insert("waste".to_string(), inputs.waste.0.clone());
    snapshot.insert("wasteReadAt".to_string(), inputs.waste.1.clone());

    Reading {
        writes,
        snapshot: Value::Object(snapshot),
        projects: reads.into_iter().map(|read| read.project).collect(),
        summary,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `getOpenStackSpendDay` of the Node server, over seeded random months.
    #[test]
    fn a_day_adds_what_node_said_it_added() -> Result<(), Box<dyn std::error::Error>> {
        let node: Value = serde_json::from_reader(flate2::read::GzDecoder::new(
            &include_bytes!("../tests/fixtures/node_spend.json.gz")[..],
        ))?;
        let days = node["days"].as_array().ok_or("no days")?;
        assert!(!days.is_empty());
        for case in days {
            let day = case["day"].as_str().ok_or("no day")?;
            let at_midnight: UsageTotals = serde_json::from_value(case["monthAtMidnight"].clone())?;
            let before = Some(&case["monthAtLastMidnight"])
                .filter(|before| !before.is_null())
                .map(|before| Midnight::Kept(before.clone()));
            let ours = serde_json::to_value(spend_day_since(day, &at_midnight, before.as_ref()))?;
            assert_eq!(ours["day"], case["output"]["day"]);
            for hours in [
                "vcpuHours",
                "memoryGbHours",
                "volumeGbHours",
                "floatingIpHours",
            ] {
                let (ours, node) = (ours[hours].as_f64(), case["output"][hours].as_f64());
                let (ours, node) = (ours.ok_or("no hours")?, node.ok_or("no hours in Node")?);
                assert!(
                    (ours - node).abs() < 1e-9,
                    "{day} {hours}: {ours}, not {node}"
                );
            }
        }
        Ok(())
    }
}
