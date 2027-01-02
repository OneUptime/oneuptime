//! Keeps a cloud account's daily costs, exactly (Node's `CloudCostWriter`).
//!
//! A read of costs returns the cloud's figure for every day of its window, and a day is read
//! many times: today grows all day, and the days before it are corrected for a while. The cost
//! table only ever appends, so the writer never writes a figure twice - it reads what is
//! already stored for the window (one sum per day and series) and writes only the DIFFERENCE
//! between the cloud's figure and that sum. The sum of a day's rows is then always the cloud's
//! latest figure.
//!
//! That heals on its own: a write that was lost is written again by the next read (the stored
//! sum is short), and a write that landed twice is taken back by the next read with a negative
//! row. A series the cloud no longer reports for a day it covers gets a row that cancels it.
//! Only an account read in full for the window is corrected so: one that could not be read
//! keeps what it has.
//!
//! A series is a day's cost of an account's service, in a Region, of a resource, in a
//! currency, with a set of tags. A figure that is the whole of its service and Region on a day
//! (`is_service_total`) leaves the resources' series as they are and brings the rest - the
//! series not billed to a resource - in line with it.
//!
//! Every series is kept on three bases - billed, amortized and net - and each in US dollars
//! too: a cost billed in dollars is its own figure in them; one billed in another currency is
//! what its cloud converted it to, or nothing where the cloud gave none.

use super::records::{CostRecord, Window, CLOUD_COST_DEFAULT_CURRENCY};
use crate::cloud_budgets::costs::{is_usd, CostBasis};
use crate::cloud_budgets::words::to_day;
use chrono::{DateTime, NaiveDate, NaiveTime, TimeZone, Utc};
use ou_db_ch::insert_refusals::of_kept_rows;
use ou_db_ch::{
    format_clickhouse_datetime, generate_time_ordered_id, ChParamType, ClickHouseClient,
    ClickHouseInsertSettings, ParamOptions, QuerySettings, Statement, TimeoutOverflowMode,
};
use ou_model_hooks::js;
use ou_telemetry::kept_names::kept_name;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

/// The table the costs are kept in.
pub const COST_TABLE: &str = "CloudCostV1";

/// Differences smaller than this are float noise, not cost (`COST_EPSILON`).
pub const COST_EPSILON: f64 = 0.000_001;

/// Below this, a figure in another currency without dollars is not taken to say the account's
/// cloud gave none (`CLOUD_COST_IN_USD_CHECK_MIN`).
pub const CLOUD_COST_IN_USD_CHECK_MIN: f64 = 0.01;

/// The most tags a cost keeps, and how long a key and a value may be.
pub const CLOUD_COST_MAX_TAGS: usize = 50;
/// How long a tag's key may be.
pub const CLOUD_COST_TAG_KEY_MAX_LENGTH: usize = 128;
/// How long a tag's value may be.
pub const CLOUD_COST_TAG_VALUE_MAX_LENGTH: usize = 256;

/// The three bases, in the order the switch offers them (`CLOUD_COST_BASES`).
pub const COST_BASES: [CostBasis; 3] = [CostBasis::Billed, CostBasis::Amortized, CostBasis::Net];

/// A cost's tags, keys in order.
pub type Tags = BTreeMap<String, String>;

fn clamp(text: &str, length: usize) -> String {
    text.trim().chars().take(length).collect()
}

/// `normalizeCloudCostTags`: keys and values as text, trimmed and cut to their lengths, empty
/// keys left out, the keys in order, and the first `CLOUD_COST_MAX_TAGS` of them.
pub fn normalize_tags<'a>(tags: impl IntoIterator<Item = (&'a str, &'a str)>) -> Tags {
    let mut entries: Vec<(String, String)> = tags
        .into_iter()
        .filter_map(|(key, value)| {
            let key: String = key
                .trim()
                .chars()
                .take(CLOUD_COST_TAG_KEY_MAX_LENGTH)
                .collect();
            (!key.is_empty()).then(|| (key, clamp(value, CLOUD_COST_TAG_VALUE_MAX_LENGTH)))
        })
        .collect();
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    entries.into_iter().take(CLOUD_COST_MAX_TAGS).collect()
}

/// A stored row's tags, as the map comes back: an object of text, or none.
pub fn read_tag_map(value: Option<&Value>) -> Tags {
    let Some(Value::Object(map)) = value else {
        return Tags::new();
    };
    let texts: Vec<(&str, String)> = map
        .iter()
        .map(|(key, value)| {
            let text = match value {
                Value::String(text) => text.clone(),
                Value::Null => String::new(),
                other => js::to_string(other),
            };
            (key.as_str(), text)
        })
        .collect();
    normalize_tags(texts.iter().map(|(k, v)| (*k, v.as_str())))
}

/// One series of one day of one account: the identity of a cost row (`CloudCostSeriesPoint`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SeriesPoint {
    /// The `CloudAccount` row id.
    pub cloud_account_id: String,
    /// The account's id in its cloud.
    pub account_id: String,
    /// "2026-11-02".
    pub day: String,
    /// The service.
    pub service: String,
    /// The Region.
    pub region: String,
    /// The resource; empty when not one resource.
    pub resource_id: String,
    /// Its currency.
    pub currency: String,
    /// Its tags, as `normalize_tags` keeps them.
    pub tags: Tags,
    /// Billed.
    pub amount: f64,
    /// Amortized; `None` means the same as billed.
    pub amortized_amount: Option<f64>,
    /// Net; `None` means the same as billed.
    pub net_amount: Option<f64>,
    /// Each in US dollars, as the cloud converted it: `None` where it gave none.
    pub amount_in_usd: Option<f64>,
    /// Amortized, in US dollars.
    pub amortized_amount_in_usd: Option<f64>,
    /// Net, in US dollars.
    pub net_amount_in_usd: Option<f64>,
    /// The whole of its account, day, service, Region and currency.
    pub is_service_total: bool,
}

fn finite(value: Option<f64>) -> Option<f64> {
    value.filter(|v| v.is_finite())
}

/// `getCloudCostPointAmount`: a point's figure on a basis - its billed figure where it has
/// none of its own.
pub fn point_amount(point: &SeriesPoint, basis: CostBasis) -> f64 {
    match basis {
        CostBasis::Billed => point.amount,
        CostBasis::Amortized => finite(point.amortized_amount).unwrap_or(point.amount),
        CostBasis::Net => finite(point.net_amount).unwrap_or(point.amount),
    }
}

/// `getCloudCostPointAmountInUsd`: a point's figure on a basis in US dollars - its own where
/// it is billed in them; else what its cloud converted it to, a basis with no figure of its own
/// being billed in dollars too - and nothing where the cloud gave none.
pub fn point_amount_in_usd(point: &SeriesPoint, basis: CostBasis) -> f64 {
    if is_usd(&point.currency) {
        return point_amount(point, basis);
    }
    let billed = finite(point.amount_in_usd).unwrap_or(0.0);
    let (own_in_usd, own) = match basis {
        CostBasis::Billed => return billed,
        CostBasis::Amortized => (point.amortized_amount_in_usd, point.amortized_amount),
        CostBasis::Net => (point.net_amount_in_usd, point.net_amount),
    };
    match (finite(own_in_usd), finite(own)) {
        (Some(in_usd), _) => in_usd,
        (None, Some(_)) => 0.0,
        (None, None) => billed,
    }
}

/// A point's six figures, each basis in its currency and in US dollars (`CloudCostAmounts`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Amounts {
    /// Billed.
    pub amount: f64,
    /// Amortized.
    pub amortized_amount: f64,
    /// Net.
    pub net_amount: f64,
    /// Billed, in US dollars.
    pub amount_in_usd: f64,
    /// Amortized, in US dollars.
    pub amortized_amount_in_usd: f64,
    /// Net, in US dollars.
    pub net_amount_in_usd: f64,
}

impl Amounts {
    fn add(&mut self, other: &Amounts) {
        self.amount += other.amount;
        self.amortized_amount += other.amortized_amount;
        self.net_amount += other.net_amount;
        self.amount_in_usd += other.amount_in_usd;
        self.amortized_amount_in_usd += other.amortized_amount_in_usd;
        self.net_amount_in_usd += other.net_amount_in_usd;
    }

    /// A basis's figure and the same in US dollars.
    fn basis(&self, basis: CostBasis) -> (f64, f64) {
        match basis {
            CostBasis::Billed => (self.amount, self.amount_in_usd),
            CostBasis::Amortized => (self.amortized_amount, self.amortized_amount_in_usd),
            CostBasis::Net => (self.net_amount, self.net_amount_in_usd),
        }
    }

    fn set_basis(&mut self, basis: CostBasis, figure: f64, in_usd: f64) {
        match basis {
            CostBasis::Billed => {
                self.amount = figure;
                self.amount_in_usd = in_usd;
            }
            CostBasis::Amortized => {
                self.amortized_amount = figure;
                self.amortized_amount_in_usd = in_usd;
            }
            CostBasis::Net => {
                self.net_amount = figure;
                self.net_amount_in_usd = in_usd;
            }
        }
    }
}

/// `amountsOf`.
pub fn amounts_of(point: &SeriesPoint) -> Amounts {
    Amounts {
        amount: point.amount,
        amortized_amount: point_amount(point, CostBasis::Amortized),
        net_amount: point_amount(point, CostBasis::Net),
        amount_in_usd: point_amount_in_usd(point, CostBasis::Billed),
        amortized_amount_in_usd: point_amount_in_usd(point, CostBasis::Amortized),
        net_amount_in_usd: point_amount_in_usd(point, CostBasis::Net),
    }
}

/// `keptAmounts`: a point's figures as it carries them - in US dollars too only when billed in
/// another currency.
fn keep_amounts(point: &mut SeriesPoint, amounts: &Amounts) {
    point.amount = amounts.amount;
    point.amortized_amount = Some(amounts.amortized_amount);
    point.net_amount = Some(amounts.net_amount);
    if is_usd(&point.currency) {
        point.amount_in_usd = None;
        point.amortized_amount_in_usd = None;
        point.net_amount_in_usd = None;
    } else {
        point.amount_in_usd = Some(amounts.amount_in_usd);
        point.amortized_amount_in_usd = Some(amounts.amortized_amount_in_usd);
        point.net_amount_in_usd = Some(amounts.net_amount_in_usd);
    }
}

/// `hasCloudCostPointsInUsd`: whether an account's points say what all of them came to in US
/// dollars - every figure billed in another currency, on every basis, has its cloud's dollars
/// of the same sign, never nothing for a cent or more - and at least one has some.
pub fn has_points_in_usd(points: &[SeriesPoint]) -> bool {
    let mut converted = false;
    let mut other = false;
    for point in points.iter().filter(|p| !is_usd(&p.currency)) {
        let amounts = amounts_of(point);
        for basis in COST_BASES {
            let (amount, in_usd) = amounts.basis(basis);
            if amount.abs() < COST_EPSILON {
                continue;
            }
            other = true;
            if in_usd != 0.0 {
                converted = true;
            }
            if amount.abs() >= CLOUD_COST_IN_USD_CHECK_MIN
                && (in_usd == 0.0 || in_usd.signum() != amount.signum())
            {
                return false;
            }
        }
    }
    converted || !other
}

/// `seriesKey`: a day-series' identity - its account's row, the day and every field that tells
/// two series apart.
pub fn series_key(point: &SeriesPoint) -> String {
    let tags: Vec<(&String, &String)> = point.tags.iter().collect();
    json!([
        point.cloud_account_id,
        point.day,
        point.service,
        point.region,
        point.resource_id,
        point.currency,
        tags,
    ])
    .to_string()
}

/// `serviceKey`: the figure a series belongs to - its account's row, day, service, Region and
/// currency - what a whole-service figure is the whole of.
pub fn service_key(point: &SeriesPoint) -> String {
    json!([
        point.cloud_account_id,
        point.day,
        point.service,
        point.region,
        point.currency,
    ])
    .to_string()
}

/// Points kept in the order they were first met, by key.
#[derive(Debug, Default)]
struct Keyed {
    order: Vec<String>,
    points: HashMap<String, SeriesPoint>,
}

impl Keyed {
    /// Adds `point`'s figures to the one of its key, or keeps it.
    fn add(&mut self, key: String, point: SeriesPoint) {
        if let Some(existing) = self.points.get_mut(&key) {
            let mut sum = amounts_of(existing);
            sum.add(&amounts_of(&point));
            keep_amounts(existing, &sum);
            return;
        }
        let mut kept = point;
        let amounts = amounts_of(&kept);
        keep_amounts(&mut kept, &amounts);
        self.order.push(key.clone());
        self.points.insert(key, kept);
    }

    fn get(&self, key: &str) -> Option<&SeriesPoint> {
        self.points.get(key)
    }

    fn values(&self) -> impl Iterator<Item = (&String, &SeriesPoint)> {
        self.order
            .iter()
            .filter_map(|key| self.points.get(key).map(|point| (key, point)))
    }
}

/// `toSeriesPoints`: the cloud's records as series points - each record of an account
/// OneUptime holds, records of the same series added up. The second figure counts the records
/// of accounts it holds no row for, left out.
pub fn to_series_points(
    account_rows: &HashMap<String, Uuid>,
    records: &[CostRecord],
) -> (Vec<SeriesPoint>, usize) {
    let mut points = Keyed::default();
    let mut without_account = 0usize;
    for record in records {
        let Some(row) = account_rows.get(&record.account_id.trim().to_lowercase()) else {
            without_account += 1;
            continue;
        };
        if !record.amount.is_finite() {
            continue;
        }
        let currency = if record.currency.is_empty() {
            CLOUD_COST_DEFAULT_CURRENCY.to_string()
        } else {
            record.currency.clone()
        };
        let point = SeriesPoint {
            cloud_account_id: row.to_string(),
            account_id: record.account_id.trim().to_string(),
            day: record.day.clone(),
            service: kept_name(&record.service).to_string(),
            region: record.region.clone(),
            resource_id: if record.is_service_total {
                String::new()
            } else {
                record.resource_id.clone()
            },
            currency,
            tags: if record.is_service_total {
                Tags::new()
            } else {
                normalize_tags(record.tags.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            },
            amount: record.amount,
            amortized_amount: record.amortized_amount,
            net_amount: record.net_amount,
            amount_in_usd: record.amount_in_usd,
            amortized_amount_in_usd: record.amortized_amount_in_usd,
            net_amount_in_usd: record.net_amount_in_usd,
            is_service_total: record.is_service_total,
        };
        let key = if point.is_service_total {
            format!("total:{}", service_key(&point))
        } else {
            series_key(&point)
        };
        points.add(key, point);
    }
    let points = points.values().map(|(_, point)| point.clone()).collect();
    (points, without_account)
}

/// A series' point with amounts: never a whole-service figure.
fn series_point(template: &SeriesPoint, amounts: &Amounts) -> SeriesPoint {
    let mut point = SeriesPoint {
        cloud_account_id: template.cloud_account_id.clone(),
        account_id: template.account_id.clone(),
        day: template.day.clone(),
        service: template.service.clone(),
        region: template.region.clone(),
        resource_id: template.resource_id.clone(),
        currency: template.currency.clone(),
        tags: template.tags.clone(),
        ..SeriesPoint::default()
    };
    keep_amounts(&mut point, amounts);
    point
}

/// `computeDeltas`: the rows to write so storage matches the cloud - for every day-series the
/// cloud reports or storage holds within the window, the cloud's figure minus the stored sum,
/// on each basis the read brought (every basis unless told), where they differ. A
/// whole-service figure's resources stay as they are, and its series not billed to a resource
/// takes up the difference.
pub fn compute_deltas(
    desired: &[SeriesPoint],
    stored: &[SeriesPoint],
    window: Window,
    bases: Option<&[CostBasis]>,
) -> Vec<SeriesPoint> {
    let start_day = to_day(window.start);
    let end_day = to_day(window.end);
    let in_window = |point: &&SeriesPoint| {
        point.day.as_str() >= start_day.as_str() && point.day.as_str() < end_day.as_str()
    };
    let bases: Vec<CostBasis> = match bases {
        Some(bases) if !bases.is_empty() => bases.to_vec(),
        _ => COST_BASES.to_vec(),
    };

    let mut totals = Keyed::default();
    let mut wanted = Keyed::default();
    for point in desired.iter().filter(in_window) {
        if point.is_service_total {
            totals.add(service_key(point), point.clone());
        } else {
            wanted.add(series_key(point), point.clone());
        }
    }

    let mut kept = Keyed::default();
    let mut total_parts: HashMap<String, (Amounts, Amounts)> = HashMap::new();
    for point in stored.iter().filter(in_window) {
        let key = service_key(point);
        if totals.get(&key).is_some() {
            let parts = total_parts.entry(key).or_default();
            if point.resource_id.is_empty() {
                parts.1.add(&amounts_of(point));
            } else {
                parts.0.add(&amounts_of(point));
            }
            continue;
        }
        kept.add(series_key(point), point.clone());
    }

    let difference = |want: &Amounts, have: &Amounts| -> Option<Amounts> {
        let mut delta = Amounts::default();
        let mut changed = false;
        for basis in &bases {
            let (want_figure, want_usd) = want.basis(*basis);
            let (have_figure, have_usd) = have.basis(*basis);
            let mut figure = 0.0;
            let mut in_usd = 0.0;
            if (want_figure - have_figure).abs() >= COST_EPSILON {
                figure = want_figure - have_figure;
                changed = true;
            }
            if (want_usd - have_usd).abs() >= COST_EPSILON {
                in_usd = want_usd - have_usd;
                changed = true;
            }
            delta.set_basis(*basis, figure, in_usd);
        }
        changed.then_some(delta)
    };

    let mut deltas = Vec::new();
    let mut seen: HashSet<&String> = HashSet::new();
    let keys: Vec<&String> = wanted
        .order
        .iter()
        .chain(kept.order.iter())
        .filter(|key| seen.insert(*key))
        .collect();
    for key in keys {
        let want = wanted.get(key);
        let have = kept.get(key);
        let Some(template) = want.or(have) else {
            continue;
        };
        let want_amounts = want.map(amounts_of).unwrap_or_default();
        let have_amounts = have.map(amounts_of).unwrap_or_default();
        if let Some(delta) = difference(&want_amounts, &have_amounts) {
            deltas.push(series_point(template, &delta));
        }
    }

    for (key, total) in totals.values() {
        let (resources, rest) = total_parts.get(key).copied().unwrap_or_default();
        let mut stored_sum = resources;
        stored_sum.add(&rest);
        if let Some(delta) = difference(&amounts_of(total), &stored_sum) {
            let mut rest_series = total.clone();
            rest_series.resource_id = String::new();
            rest_series.tags = Tags::new();
            deltas.push(series_point(&rest_series, &delta));
        }
    }
    deltas
}

fn day_start(day: NaiveDate) -> String {
    format_clickhouse_datetime(Utc.from_utc_datetime(&day.and_time(NaiveTime::MIN)))
}

/// `buildStoredSumsStatement`: the stored sums of some accounts' series over a window - one row
/// per account, day and series, with its sum on each basis, in its currency and in US dollars.
pub fn stored_sums_statement(
    project_id: Uuid,
    cloud_account_ids: &[String],
    window: Window,
) -> Statement {
    let mut statement = Statement::new();
    statement.push_sql(&format!(
        "SELECT toString(cloudAccountId) AS accountRowId, any(accountId) AS cloudAccountName, toString(toDate(day, 'UTC')) AS dayText, service AS serviceName, region AS regionName, resourceId AS resourceKey, currency AS currencyCode, tags AS tagMap, sum(cost) AS total, sum(amortizedCost) AS amortizedTotal, sum(netCost) AS netTotal, sum(costInUsd) AS totalInUsd, sum(amortizedCostInUsd) AS amortizedTotalInUsd, sum(netCostInUsd) AS netTotalInUsd FROM {COST_TABLE} WHERE projectId = "
    ));
    statement.push_text_param(&project_id.to_string(), ParamOptions::plain());
    statement.push_sql(" AND has(");
    statement.push_text_array_param(cloud_account_ids, ParamOptions::plain());
    statement.push_sql(", cloudAccountId) AND day >= ");
    statement.push_param(ChParamType::DateTime, day_start(window.start));
    statement.push_sql(" AND day < ");
    statement.push_param(ChParamType::DateTime, day_start(window.end));
    statement.push_sql(
        " GROUP BY accountRowId, dayText, serviceName, regionName, resourceKey, currencyCode, tagMap",
    );
    statement
}

fn read_text(row: &Map<String, Value>, key: &str) -> String {
    match row.get(key) {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => js::to_string(other),
    }
}

/// A stored sum in US dollars, as the query gave it: nothing where it gave none.
fn read_sum_in_usd(value: Option<&Value>) -> f64 {
    let number = value.map_or(f64::NAN, js::to_number);
    if number.is_finite() {
        number
    } else {
        0.0
    }
}

/// `readStoredSums`: rows of the stored-sums query, read back as series points.
pub fn read_stored_sums(rows: &[Value]) -> Vec<SeriesPoint> {
    let mut points = Vec::new();
    for row in rows.iter().filter_map(Value::as_object) {
        let total = row.get("total").map_or(f64::NAN, js::to_number);
        let day = match row.get("dayText") {
            Some(Value::String(day)) => day.clone(),
            _ => String::new(),
        };
        if !total.is_finite() || day.is_empty() {
            continue;
        }
        // A sum the query did not give (or gave as null) is the billed one, as the column's
        // DEFAULT is (`row[key] ?? total`).
        let figure = |key: &str| {
            let value = match row.get(key) {
                None | Some(Value::Null) => total,
                Some(value) => js::to_number(value),
            };
            if value.is_finite() {
                value
            } else {
                total
            }
        };
        let currency = {
            let code = read_text(row, "currencyCode");
            if code.is_empty() {
                CLOUD_COST_DEFAULT_CURRENCY.to_string()
            } else {
                code
            }
        };
        let in_usd = !is_usd(&currency);
        points.push(SeriesPoint {
            cloud_account_id: read_text(row, "accountRowId"),
            account_id: read_text(row, "cloudAccountName"),
            day,
            service: read_text(row, "serviceName"),
            region: read_text(row, "regionName"),
            resource_id: read_text(row, "resourceKey"),
            tags: read_tag_map(row.get("tagMap")),
            amount: total,
            amortized_amount: Some(figure("amortizedTotal")),
            net_amount: Some(figure("netTotal")),
            amount_in_usd: in_usd.then(|| read_sum_in_usd(row.get("totalInUsd"))),
            amortized_amount_in_usd: in_usd
                .then(|| read_sum_in_usd(row.get("amortizedTotalInUsd"))),
            net_amount_in_usd: in_usd.then(|| read_sum_in_usd(row.get("netTotalInUsd"))),
            currency,
            is_service_total: false,
        });
    }
    points
}

/// Who the rows are written for (`CloudCostWriteTarget`).
#[derive(Debug, Clone)]
pub struct WriteTarget {
    /// The project.
    pub project_id: Uuid,
    /// The connection that read them.
    pub connection_id: Uuid,
    /// `aws`, `azure` or `gcp`.
    pub provider: String,
    /// An account's id in its cloud (lower case) -> its `CloudAccount` row id.
    pub account_rows: HashMap<String, Uuid>,
}

/// `buildRows`: the rows of a set of deltas, in the cost table's shape.
pub fn build_rows(target: &WriteTarget, deltas: &[SeriesPoint], now: DateTime<Utc>) -> Vec<Value> {
    let read_at = format_clickhouse_datetime(now);
    deltas
        .iter()
        .map(|delta| {
            let day = crate::cloud_budgets::words::from_day(&delta.day)
                .map(day_start)
                .unwrap_or_else(|| delta.day.clone());
            json!({
                "_id": generate_time_ordered_id(now),
                "projectId": target.project_id.to_string(),
                "cloudAccountId": delta.cloud_account_id,
                "cloudConnectionId": target.connection_id.to_string(),
                "provider": target.provider,
                "accountId": delta.account_id,
                "day": day,
                "service": delta.service,
                "region": delta.region,
                "resourceId": delta.resource_id,
                "cost": delta.amount,
                "amortizedCost": point_amount(delta, CostBasis::Amortized),
                "netCost": point_amount(delta, CostBasis::Net),
                "currency": delta.currency,
                "costInUsd": point_amount_in_usd(delta, CostBasis::Billed),
                "amortizedCostInUsd": point_amount_in_usd(delta, CostBasis::Amortized),
                "netCostInUsd": point_amount_in_usd(delta, CostBasis::Net),
                "tags": normalize_tags(delta.tags.iter().map(|(k, v)| (k.as_str(), v.as_str()))),
                "readAt": read_at,
                "createdAt": read_at,
            })
        })
        .collect()
}

/// What a write did (`CloudCostWriteResult`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WriteResult {
    /// Day-series the cloud reported for the accounts read.
    pub series_count: usize,
    /// Rows written: only series whose figure changed.
    pub rows_written: usize,
    /// Records of accounts OneUptime holds no row for, left out.
    pub records_without_account: usize,
}

/// A read of the stored sums: no more than a minute, and an error past it.
fn read_settings() -> QuerySettings {
    QuerySettings {
        max_execution_time_secs: Some(60),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    }
}

/// The stored sums of some accounts over a window, read back as points.
pub async fn read_stored(
    client: &ClickHouseClient,
    project_id: Uuid,
    cloud_account_ids: &[String],
    window: Window,
) -> Result<Vec<SeriesPoint>, String> {
    let rows = client
        .query_statement_json_values(
            &stored_sums_statement(project_id, cloud_account_ids, window),
            &read_settings(),
        )
        .await
        .map_err(|err| format!("The stored costs could not be read: {err}"))?;
    Ok(read_stored_sums(&rows))
}

/// `write`: storage brought in line with what the cloud reports for the window, for the
/// accounts read in full - the stored sums read, the differences written. Acknowledged once
/// flushed, not once buffered: the next read must find these rows in the stored sums, or it
/// would write them again.
pub async fn write(
    client: &ClickHouseClient,
    target: &WriteTarget,
    window: Window,
    records: &[CostRecord],
    accounts_read: &HashSet<String>,
    bases: Option<&[CostBasis]>,
    now: DateTime<Utc>,
) -> Result<WriteResult, String> {
    let read_records: Vec<CostRecord> = records
        .iter()
        .filter(|record| accounts_read.contains(&record.account_id.trim().to_lowercase()))
        .cloned()
        .collect();
    let (points, without_account) = to_series_points(&target.account_rows, &read_records);
    let mut cloud_account_ids: Vec<String> = accounts_read
        .iter()
        .filter_map(|account| target.account_rows.get(account))
        .map(Uuid::to_string)
        .collect();
    cloud_account_ids.sort();
    if cloud_account_ids.is_empty() {
        return Ok(WriteResult {
            series_count: 0,
            rows_written: 0,
            records_without_account: without_account,
        });
    }
    let stored = read_stored(client, target.project_id, &cloud_account_ids, window).await?;
    let deltas = compute_deltas(&points, &stored, window, bases);
    if !deltas.is_empty() {
        let mut body = String::new();
        for row in build_rows(target, &deltas, now) {
            body.push_str(&row.to_string());
            body.push('\n');
        }
        let settings = ClickHouseInsertSettings {
            async_insert: true,
            wait_for_async_insert: true,
            ..ClickHouseInsertSettings::default()
        };
        // The next read finds the same differences when they are not stored.
        let written =
            client.insert_json_each_row_bytes_with_settings(COST_TABLE, body.as_bytes(), &settings);
        of_kept_rows(written)
            .await
            .map_err(|err| format!("The costs could not be written: {err}"))?;
    }
    Ok(WriteResult {
        series_count: points.len(),
        rows_written: deltas.len(),
        records_without_account: without_account,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(text: &str) -> NaiveDate {
        NaiveDate::parse_from_str(text, "%Y-%m-%d").unwrap_or_default()
    }

    fn point(day: &str, service: &str, resource: &str, amount: f64) -> SeriesPoint {
        SeriesPoint {
            cloud_account_id: "row".to_string(),
            account_id: "123".to_string(),
            day: day.to_string(),
            service: service.to_string(),
            region: "us-east-1".to_string(),
            resource_id: resource.to_string(),
            currency: "USD".to_string(),
            amount,
            ..SeriesPoint::default()
        }
    }

    fn window() -> Window {
        Window {
            start: day("2026-12-01"),
            end: day("2026-12-03"),
        }
    }

    #[test]
    fn tags_are_trimmed_cut_ordered_and_counted() {
        let long_key = "k".repeat(200);
        let tags = normalize_tags([
            (" b ", " 2 "),
            ("", "x"),
            ("a", "1"),
            (long_key.as_str(), "v"),
        ]);
        let keys: Vec<&String> = tags.keys().collect();
        assert_eq!(keys.len(), 3);
        assert_eq!(keys[0], "a");
        assert_eq!(tags.get("b").map(String::as_str), Some("2"));
        assert!(tags
            .keys()
            .any(|k| k.len() == CLOUD_COST_TAG_KEY_MAX_LENGTH));
        let many: Vec<(String, String)> =
            (0..60).map(|i| (format!("k{i:02}"), "v".into())).collect();
        assert_eq!(
            normalize_tags(many.iter().map(|(k, v)| (k.as_str(), v.as_str()))).len(),
            CLOUD_COST_MAX_TAGS
        );
        assert_eq!(
            read_tag_map(Some(&json!({"team": "web", "n": 5, "z": null}))).get("n"),
            Some(&"5".to_string())
        );
        assert!(read_tag_map(Some(&json!(["x"]))).is_empty());
    }

    #[test]
    fn a_basis_without_a_figure_of_its_own_is_billed() {
        let mut eur = point("2026-12-01", "S", "", 10.0);
        eur.currency = "EUR".to_string();
        eur.amount_in_usd = Some(11.0);
        assert_eq!(point_amount(&eur, CostBasis::Net), 10.0);
        assert_eq!(point_amount_in_usd(&eur, CostBasis::Amortized), 11.0);
        eur.amortized_amount = Some(8.0);
        // An amortized figure of its own without dollars: nothing in dollars.
        assert_eq!(point_amount_in_usd(&eur, CostBasis::Amortized), 0.0);
        eur.amortized_amount_in_usd = Some(8.8);
        assert_eq!(point_amount_in_usd(&eur, CostBasis::Amortized), 8.8);
        let usd = point("2026-12-01", "S", "", 5.0);
        assert_eq!(point_amount_in_usd(&usd, CostBasis::Net), 5.0);
    }

    #[test]
    fn only_the_difference_is_written_and_a_series_gone_is_cancelled() {
        let desired = vec![
            point("2026-12-01", "EC2", "", 10.0),
            point("2026-12-01", "EC2", "", 2.5),
            point("2026-12-02", "S3", "", 4.0),
            // Outside the window: never written.
            point("2026-12-05", "S3", "", 9.0),
        ];
        let stored = vec![
            point("2026-12-01", "EC2", "", 12.5),
            point("2026-12-02", "S3", "", 1.0),
            point("2026-12-02", "Lambda", "", 3.0),
        ];
        let deltas = compute_deltas(&desired, &stored, window(), None);
        assert_eq!(deltas.len(), 2, "{deltas:?}");
        let s3 = deltas.iter().find(|d| d.service == "S3");
        assert_eq!(s3.map(|d| d.amount), Some(3.0));
        let lambda = deltas.iter().find(|d| d.service == "Lambda");
        assert_eq!(lambda.map(|d| d.amount), Some(-3.0));
        assert_eq!(lambda.and_then(|d| d.net_amount), Some(-3.0));
    }

    #[test]
    fn a_basis_the_read_did_not_bring_keeps_what_is_stored() {
        let mut want = point("2026-12-01", "VM", "", 10.0);
        want.amortized_amount = Some(7.0);
        let mut have = point("2026-12-01", "VM", "", 9.0);
        have.amortized_amount = Some(5.0);
        let deltas = compute_deltas(&[want], &[have], window(), Some(&[CostBasis::Amortized]));
        assert_eq!(deltas.len(), 1);
        assert_eq!(deltas[0].amount, 0.0);
        assert_eq!(deltas[0].amortized_amount, Some(2.0));
    }

    #[test]
    fn a_whole_service_figure_keeps_its_resources_and_brings_the_rest_in_line() {
        let mut total = point("2026-12-01", "EC2", "", 100.0);
        total.is_service_total = true;
        let stored = vec![
            point("2026-12-01", "EC2", "i-1", 60.0),
            point("2026-12-01", "EC2", "", 30.0),
        ];
        let deltas = compute_deltas(&[total], &stored, window(), None);
        assert_eq!(deltas.len(), 1);
        assert_eq!(deltas[0].resource_id, "");
        assert!((deltas[0].amount - 10.0).abs() < 1e-9);
        assert!(!deltas[0].is_service_total);
    }

    #[test]
    fn records_of_accounts_without_a_row_are_left_out_and_series_add_up() {
        let row = Uuid::nil();
        let rows: HashMap<String, Uuid> = [("123456789012".to_string(), row)].into();
        let record = CostRecord {
            account_id: "123456789012".to_string(),
            day: "2026-12-01".to_string(),
            service: "EC2".to_string(),
            amount: 5.0,
            ..CostRecord::default()
        };
        let other = CostRecord {
            account_id: "999".to_string(),
            ..record.clone()
        };
        let (points, without) = to_series_points(&rows, &[record.clone(), record, other]);
        assert_eq!(without, 1);
        assert_eq!(points.len(), 1);
        assert_eq!(points[0].amount, 10.0);
        assert_eq!(points[0].currency, "USD");
        assert_eq!(points[0].cloud_account_id, row.to_string());
    }

    /// Google's bill is read from a table of the customer's own.
    #[test]
    fn the_name_of_a_service_is_kept_up_to_512_characters_long() {
        let rows: HashMap<String, Uuid> = [("123".to_string(), Uuid::nil())].into();
        let record = |service: String| CostRecord {
            account_id: "123".to_string(),
            day: "2026-12-01".to_string(),
            service,
            amount: 5.0,
            ..CostRecord::default()
        };
        let (points, _) = to_series_points(&rows, &[record("é".repeat(512))]);
        assert_eq!(points[0].service, "é".repeat(512));
        // Its figures are of one series, which is what is stored and read back.
        let long = [513, 100_000].map(|length| record("é".repeat(length)));
        let (points, _) = to_series_points(&rows, &long);
        assert_eq!(points.len(), 1);
        assert_eq!(points[0].service, "é".repeat(512));
        assert_eq!(points[0].amount, 10.0);
    }

    #[test]
    fn dollars_are_said_only_when_every_figure_has_them() {
        let mut eur = point("2026-12-01", "S", "", 10.0);
        eur.currency = "EUR".to_string();
        assert!(!has_points_in_usd(&[eur.clone()]));
        eur.amount_in_usd = Some(11.0);
        assert!(has_points_in_usd(&[eur.clone()]));
        let mut negative = eur.clone();
        negative.amount_in_usd = Some(-11.0);
        assert!(!has_points_in_usd(&[negative]));
        assert!(has_points_in_usd(&[point("2026-12-01", "S", "", 3.0)]));
    }

    #[test]
    fn stored_sums_read_back_as_points() {
        let rows = vec![
            json!({"accountRowId": "row", "cloudAccountName": "123", "dayText": "2026-12-01",
                "serviceName": "EC2", "regionName": "", "resourceKey": "", "currencyCode": "EUR",
                "tagMap": {"team": "web"}, "total": 4.5, "amortizedTotal": "4", "netTotal": null,
                "totalInUsd": 5, "amortizedTotalInUsd": 4.4, "netTotalInUsd": null}),
            json!({"dayText": "", "total": 1}),
        ];
        let points = read_stored_sums(&rows);
        assert_eq!(points.len(), 1);
        assert_eq!(points[0].amortized_amount, Some(4.0));
        assert_eq!(points[0].net_amount, Some(4.5));
        assert_eq!(points[0].amount_in_usd, Some(5.0));
        assert_eq!(points[0].net_amount_in_usd, Some(0.0));
        assert_eq!(points[0].tags.get("team").map(String::as_str), Some("web"));
        let statement = stored_sums_statement(Uuid::nil(), &["row".to_string()], window());
        assert!(statement.sql.contains("GROUP BY accountRowId"));
        let target = WriteTarget {
            project_id: Uuid::nil(),
            connection_id: Uuid::nil(),
            provider: "aws".to_string(),
            account_rows: HashMap::new(),
        };
        let rows = build_rows(&target, &points, Utc::now());
        assert_eq!(rows[0]["day"], json!("2026-12-01 00:00:00"));
        assert_eq!(rows[0]["costInUsd"], json!(5.0));
        assert_eq!(rows[0]["tags"]["team"], json!("web"));
    }
}
