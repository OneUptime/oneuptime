//! What a cloud's costs say over days and months, as Node's `Types/Cloud/CloudCost`,
//! `CloudCostBasis`, `CloudCostAnomaly` and `CloudCostForecast` read them: the month on course
//! at the last full week's pace, the days that cost far more than usual, and the months ahead
//! as forecast.

use super::words::{from_day, locale_order, round_cents, round_cost, to_day, to_month};
use chrono::{Datelike, Duration, NaiveDate};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Each day's total, "2026-11-02" -> amount.
pub type DailyTotals = BTreeMap<String, f64>;

/// Each day's cost by service: "2026-11-02" -> service -> amount.
pub type DailyServiceTotals = BTreeMap<String, BTreeMap<String, f64>>;

/// The full days before the newest one read whose average is the month's pace.
pub const CLOUD_COST_PACE_DAYS: usize = 7;

/// The days of costs ClickHouse keeps (`CLOUD_COST_HISTORY_DAYS`).
pub const CLOUD_COST_HISTORY_DAYS: i64 = 400;

/// The currency every cloud's billing converts costs to.
pub const CLOUD_COST_USD: &str = "USD";

/// A cost's basis (`CloudCostBasis`): what a charge counts as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CostBasis {
    /// Each charge on the day it was billed.
    Billed,
    /// Commitment fees spread over the days and resources they cover.
    Amortized,
    /// Amortized, less credits, refunds and discounts.
    Net,
}

impl CostBasis {
    /// The basis a stored text names, when it names one.
    pub fn read(value: Option<&str>) -> Option<Self> {
        match value {
            Some("billed") => Some(Self::Billed),
            Some("amortized") => Some(Self::Amortized),
            Some("net") => Some(Self::Net),
            _ => None,
        }
    }

    /// How the basis is stored: "billed", "amortized", "net".
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Billed => "billed",
            Self::Amortized => "amortized",
            Self::Net => "net",
        }
    }

    /// The column a cost in the budget's own currency is read from.
    pub const fn column(self) -> &'static str {
        match self {
            Self::Billed => "cost",
            Self::Amortized => "amortizedCost",
            Self::Net => "netCost",
        }
    }

    /// The column a cost converted to US dollars is read from.
    pub const fn usd_column(self) -> &'static str {
        match self {
            Self::Billed => "costInUsd",
            Self::Amortized => "amortizedCostInUsd",
            Self::Net => "netCostInUsd",
        }
    }

    /// `getCloudCostColumn`: the column a budget in `currency` reads.
    pub fn column_for(self, currency: &str) -> &'static str {
        if is_usd(currency) {
            self.usd_column()
        } else {
            self.column()
        }
    }
}

/// The basis a budget that names none reads (`CLOUD_COST_DEFAULT_BASIS`).
pub const DEFAULT_COST_BASIS: CostBasis = CostBasis::Amortized;

/// `isCloudCostUsd`.
pub fn is_usd(currency: &str) -> bool {
    currency.trim().eq_ignore_ascii_case(CLOUD_COST_USD)
}

/// The first day of `date`'s month.
pub fn start_of_month(date: NaiveDate) -> NaiveDate {
    date.with_day(1).unwrap_or(date)
}

/// The first day of the month `months` after `date`'s (`addUtcMonths`).
pub fn add_months(date: NaiveDate, months: i32) -> NaiveDate {
    let index = date.year() * 12 + i32::try_from(date.month0()).unwrap_or(0) + months;
    let year = index.div_euclid(12);
    let month = u32::try_from(index.rem_euclid(12)).unwrap_or(0) + 1;
    NaiveDate::from_ymd_opt(year, month, 1).unwrap_or(date)
}

/// `addUtcDays`.
pub fn add_days(date: NaiveDate, days: i64) -> NaiveDate {
    date.checked_add_signed(Duration::days(days))
        .unwrap_or(date)
}

/// The days of `date`'s month.
pub fn days_in_month(date: NaiveDate) -> u32 {
    let next = add_months(start_of_month(date), 1);
    add_days(next, -1).day()
}

/// The days of a "2026-11" month.
pub fn days_in_month_text(month: &str) -> u32 {
    from_day(&format!("{month}-01")).map_or(30, days_in_month)
}

/// "2026-11" plus `count` months.
pub fn add_month_text(month: &str, count: i32) -> String {
    match from_day(&format!("{month}-01")) {
        Some(date) => to_month(add_months(date, count)),
        None => month.to_string(),
    }
}

/// What `projectCloudMonthCost` says of a month.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MonthProjection {
    /// This month so far.
    pub month_to_date: f64,
    /// So far, and the days left at the pace.
    pub projected_month: f64,
    /// The newest day read.
    pub latest_day: Option<String>,
    /// The pace the days left were projected at.
    pub daily_pace: Option<f64>,
}

/// `projectCloudMonthCost`: the month's total at the pace of the last full week - what it cost
/// so far, and each day still to come at the average of the seven days before the newest one
/// read. With less than a week read, the days there are.
pub fn project_month_cost(daily_totals: &DailyTotals, today: NaiveDate) -> MonthProjection {
    let month_start = to_day(start_of_month(today));
    let today_day = to_day(today);
    let month_to_date: f64 = daily_totals
        .iter()
        .filter(|(day, _)| {
            day.as_str() >= month_start.as_str() && day.as_str() <= today_day.as_str()
        })
        .map(|(_, amount)| *amount)
        .sum();
    let Some(latest_day) = daily_totals.keys().next_back().cloned() else {
        return MonthProjection::default();
    };
    let before: Vec<&String> = daily_totals
        .keys()
        .filter(|day| day.as_str() < latest_day.as_str())
        .collect();
    let pace_days: Vec<&String> = before
        .iter()
        .skip(before.len().saturating_sub(CLOUD_COST_PACE_DAYS))
        .copied()
        .collect();
    let pace_source: Vec<&String> = if pace_days.is_empty() {
        vec![&latest_day]
    } else {
        pace_days
    };
    let pace_total: f64 = pace_source
        .iter()
        .map(|day| daily_totals.get(day.as_str()).copied().unwrap_or(0.0))
        .sum();
    let pace = pace_total / pace_source.len() as f64;
    let last_day_of_month = f64::from(days_in_month(today));
    let reported_through = match from_day(&latest_day) {
        Some(latest) if latest >= start_of_month(today) => f64::from(latest.day()),
        _ => 0.0,
    };
    let days_left = (last_day_of_month - reported_through).max(0.0);
    MonthProjection {
        month_to_date,
        projected_month: month_to_date + pace * days_left,
        latest_day: Some(latest_day),
        daily_pace: Some(pace),
    }
}

// ---------------------------------------------------------------------------------------------
// Unusual days (`CloudCostAnomaly`)
// ---------------------------------------------------------------------------------------------

/// The days before the one judged that its usual is taken from.
pub const ANOMALY_BASELINE_DAYS: i64 = 14;
/// Of those, the days with a cost an account needs before it is judged.
pub const ANOMALY_MIN_HISTORY_DAYS: usize = 7;
/// A service's day this many times its usual is unusual.
pub const ANOMALY_SERVICE_RATIO: f64 = 2.0;
/// The whole account's day this many times its usual is unusual.
pub const ANOMALY_ACCOUNT_RATIO: f64 = 1.5;
/// At least this much more than usual, in the account's currency.
pub const ANOMALY_MIN_INCREASE: f64 = 10.0;
/// And at least this share of the account's usual day, in percent.
pub const ANOMALY_MIN_SHARE_PERCENT: f64 = 5.0;
/// The full days judged after a read: the newest one and those before it.
pub const ANOMALY_DAYS_JUDGED: i64 = 14;
/// At most this many of a day are kept.
pub const ANOMALIES_PER_DAY: usize = 5;
/// And at most this many in all.
pub const ANOMALIES_KEPT: usize = 20;

/// A day that cost far more than usual: a service's, or - with no service - the whole scope's.
#[derive(Debug, Clone, PartialEq)]
pub struct CostAnomaly {
    /// The day, "2026-11-03".
    pub day: String,
    /// The service; empty for the scope as a whole.
    pub service: String,
    /// What the day cost.
    pub amount: f64,
    /// What a day usually costs.
    pub usual: f64,
}

impl CostAnomaly {
    /// `readCloudCostAnomaly`: an anomaly as stored, read back; `None` when it is malformed.
    pub fn read(value: &serde_json::Value) -> Option<Self> {
        let record = value.as_object()?;
        let day = record.get("day")?.as_str()?;
        if !is_day_text(day) {
            return None;
        }
        let amount = record
            .get("amount")
            .map_or(f64::NAN, ou_model_hooks::js::to_number);
        let usual = record
            .get("usual")
            .map_or(f64::NAN, ou_model_hooks::js::to_number);
        if !amount.is_finite() || !usual.is_finite() || amount <= 0.0 || usual < 0.0 {
            return None;
        }
        Some(Self {
            day: day.to_string(),
            service: record
                .get("service")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_string(),
            amount,
            usual,
        })
    }

    /// `getCloudCostAnomalyRatio`: how many times its usual the day cost.
    pub fn ratio(&self) -> f64 {
        if self.usual > 0.0 {
            self.amount / self.usual
        } else {
            f64::INFINITY
        }
    }

    /// `getCloudCostAnomalyIncrease`.
    pub fn increase(&self) -> f64 {
        self.amount - self.usual
    }
}

/// Whether text has the shape of a day: four digits, two, two (`/^\d{4}-\d{2}-\d{2}$/`).
fn is_day_text(day: &str) -> bool {
    let bytes = day.as_bytes();
    bytes.len() == 10
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            4 | 7 => *byte == b'-',
            _ => byte.is_ascii_digit(),
        })
}

/// `getCloudCostMedian`: the median of the finite amounts; 0 for none.
pub fn median(amounts: &[f64]) -> f64 {
    let mut sorted: Vec<f64> = amounts.iter().copied().filter(|a| a.is_finite()).collect();
    sorted.sort_by(f64::total_cmp);
    let count = sorted.len();
    if count == 0 {
        return 0.0;
    }
    let middle = count / 2;
    if count % 2 == 1 {
        sorted.get(middle).copied().unwrap_or(0.0)
    } else {
        let low = sorted.get(middle - 1).copied().unwrap_or(0.0);
        let high = sorted.get(middle).copied().unwrap_or(0.0);
        (low + high) / 2.0
    }
}

/// `getCloudCostAnomalyDay`: the newest full day judged - the day before the newest one read.
pub fn anomaly_day(latest_day: Option<&str>) -> Option<String> {
    let latest = from_day(latest_day?)?;
    Some(to_day(add_days(latest, -1)))
}

fn day_total(totals: &DailyServiceTotals, day: &str) -> f64 {
    totals
        .get(day)
        .map_or(0.0, |services| services.values().sum())
}

/// The scope's first day with a cost: the days before it were not read.
fn first_cost_day(totals: &DailyServiceTotals) -> Option<String> {
    totals
        .keys()
        .filter(|day| day_total(totals, day) > 0.0)
        .min()
        .cloned()
}

/// The baseline days of `judged` that come on or after `first_cost_day`, oldest first.
fn baseline_days(judged: NaiveDate, first_cost_day: Option<&str>) -> Vec<String> {
    (1..=ANOMALY_BASELINE_DAYS)
        .rev()
        .map(|back| to_day(add_days(judged, -back)))
        .filter(|day| first_cost_day.is_some_and(|first| day.as_str() >= first))
        .collect()
}

/// `findCloudCostDayAnomalies`: the scope's day, and each service's, against the median of the
/// 14 days before it.
pub fn find_day_anomalies(totals: &DailyServiceTotals, day: &str) -> Vec<CostAnomaly> {
    let Some(judged) = from_day(day) else {
        return Vec::new();
    };
    let first = first_cost_day(totals);
    let baseline = baseline_days(judged, first.as_deref());
    if baseline.len() < ANOMALY_MIN_HISTORY_DAYS {
        return Vec::new();
    }
    let account_days: Vec<f64> = baseline.iter().map(|d| day_total(totals, d)).collect();
    let account_usual = median(&account_days);
    let min_increase = ANOMALY_MIN_INCREASE.max(account_usual * ANOMALY_MIN_SHARE_PERCENT / 100.0);
    let is_unusual = |amount: f64, usual: f64, ratio: f64| {
        amount >= usual * ratio && amount - usual >= min_increase
    };
    let mut anomalies = Vec::new();
    let account_amount = day_total(totals, day);
    if is_unusual(account_amount, account_usual, ANOMALY_ACCOUNT_RATIO) {
        anomalies.push(CostAnomaly {
            day: day.to_string(),
            service: String::new(),
            amount: round_cost(account_amount),
            usual: round_cost(account_usual),
        });
    }
    let mut services = Vec::new();
    if let Some(day_services) = totals.get(day) {
        for (service, amount) in day_services {
            let usual = median(
                &baseline
                    .iter()
                    .map(|d| {
                        totals
                            .get(d)
                            .and_then(|s| s.get(service))
                            .copied()
                            .unwrap_or(0.0)
                    })
                    .collect::<Vec<_>>(),
            );
            if is_unusual(*amount, usual, ANOMALY_SERVICE_RATIO) {
                services.push(CostAnomaly {
                    day: day.to_string(),
                    service: service.clone(),
                    amount: round_cost(*amount),
                    usual: round_cost(usual),
                });
            }
        }
    }
    services.sort_by(|a, b| {
        b.increase()
            .total_cmp(&a.increase())
            .then_with(|| locale_order(&a.service, &b.service))
    });
    anomalies.extend(services);
    anomalies.truncate(ANOMALIES_PER_DAY);
    anomalies
}

/// `findCloudCostAnomalies`: the scope's unusual days, each of its last full days, newest first.
pub fn find_anomalies(totals: &DailyServiceTotals, latest_day: Option<&str>) -> Vec<CostAnomaly> {
    let Some(newest) = anomaly_day(latest_day).and_then(|day| from_day(&day)) else {
        return Vec::new();
    };
    let mut anomalies = Vec::new();
    for back in 0..ANOMALY_DAYS_JUDGED {
        anomalies.extend(find_day_anomalies(totals, &to_day(add_days(newest, -back))));
    }
    anomalies.truncate(ANOMALIES_KEPT);
    anomalies
}

/// One day's unusual costs.
#[derive(Debug, Clone, PartialEq)]
pub struct AnomalyGroup {
    /// The day, "2026-11-19".
    pub day: String,
    /// What cost far more than usual on it.
    pub anomalies: Vec<CostAnomaly>,
}

/// `groupCloudCostAnomaliesByDay`: the anomalies by day, newest day first.
pub fn group_by_day(anomalies: &[CostAnomaly]) -> Vec<AnomalyGroup> {
    let mut by_day: BTreeMap<String, Vec<CostAnomaly>> = BTreeMap::new();
    for anomaly in anomalies {
        by_day
            .entry(anomaly.day.clone())
            .or_default()
            .push(anomaly.clone());
    }
    by_day
        .into_iter()
        .rev()
        .map(|(day, anomalies)| AnomalyGroup { day, anomalies })
        .collect()
}

/// `getStartedCloudCostAnomalies`: of each day, the unusual costs that were not unusual the
/// day before - a run of high days is told once, on its first.
pub fn started_anomalies(groups: &[AnomalyGroup]) -> Vec<AnomalyGroup> {
    let services_by_day: HashMap<&str, BTreeSet<&str>> = groups
        .iter()
        .map(|group| {
            (
                group.day.as_str(),
                group.anomalies.iter().map(|a| a.service.as_str()).collect(),
            )
        })
        .collect();
    let mut started = Vec::new();
    for group in groups {
        let day_before = from_day(&group.day).map(|day| to_day(add_days(day, -1)));
        let before = day_before
            .as_deref()
            .and_then(|day| services_by_day.get(day));
        let anomalies: Vec<CostAnomaly> = group
            .anomalies
            .iter()
            .filter(|a| before.is_none_or(|services| !services.contains(a.service.as_str())))
            .cloned()
            .collect();
        if !anomalies.is_empty() {
            started.push(AnomalyGroup {
                day: group.day.clone(),
                anomalies,
            });
        }
    }
    started
}

// ---------------------------------------------------------------------------------------------
// Forecast (`CloudCostForecast`)
// ---------------------------------------------------------------------------------------------

/// How many months ahead a forecast says.
pub const FORECAST_MONTHS_AHEAD: i32 = 12;
/// Full months a trend is forecast from.
const FORECAST_MIN_MONTHS_FOR_TREND: usize = 3;
/// Full months a season is forecast from: a year.
const FORECAST_MIN_MONTHS_FOR_SEASON: usize = 12;

/// `getCloudCostForecastHistory`: the full months before this one from the first that cost
/// anything, each month there, in cents.
fn forecast_history(history: &BTreeMap<String, f64>, current_month: &str) -> Vec<(String, f64)> {
    let amounts: BTreeMap<&str, f64> = history
        .iter()
        .filter(|(month, _)| is_month_text(month) && month.as_str() < current_month)
        .map(|(month, amount)| {
            (
                month.as_str(),
                if amount.is_finite() { *amount } else { 0.0 },
            )
        })
        .collect();
    let Some(first) = amounts
        .iter()
        .filter(|(_, amount)| **amount > 0.005)
        .map(|(month, _)| *month)
        .min()
    else {
        return Vec::new();
    };
    let mut months = Vec::new();
    let mut month = first.to_string();
    while month.as_str() < current_month {
        let amount = amounts.get(month.as_str()).copied().unwrap_or(0.0);
        months.push((month.clone(), round_cents(amount)));
        let next = add_month_text(&month, 1);
        if next <= month {
            break;
        }
        month = next;
    }
    months
}

/// `isCloudCostMonth`.
fn is_month_text(value: &str) -> bool {
    let bytes = value.as_bytes();
    let shaped = bytes.len() == 7
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            4 => *byte == b'-',
            _ => byte.is_ascii_digit(),
        });
    shaped
        && value
            .get(5..7)
            .and_then(|m| m.parse::<u32>().ok())
            .is_some_and(|m| (1..=12).contains(&m))
}

/// `fitCloudCostTrend`: a Theil-Sen line - the median of the slopes between every two points,
/// and the median of what is left.
fn fit_trend(points: &[(f64, f64)]) -> (f64, f64) {
    if points.is_empty() {
        return (0.0, 0.0);
    }
    let mut slopes = Vec::new();
    for (i, (xi, yi)) in points.iter().enumerate() {
        for (xj, yj) in points.iter().skip(i + 1) {
            let dx = xj - xi;
            if dx != 0.0 {
                slopes.push((yj - yi) / dx);
            }
        }
    }
    let slope = if slopes.is_empty() {
        0.0
    } else {
        median(&slopes)
    };
    let intercept = median(
        &points
            .iter()
            .map(|(x, y)| y - slope * x)
            .collect::<Vec<_>>(),
    );
    (slope, intercept)
}

/// `forecastCloudCosts` as `getCloudCostForecastByMonth` reads it: each month ahead of this one,
/// "2026-12" -> what it is forecast to cost.
pub fn forecast_months_ahead(
    history: &BTreeMap<String, f64>,
    current_month: &str,
    daily_pace: f64,
) -> BTreeMap<String, f64> {
    let history = forecast_history(history, current_month);
    let n = history.len();
    let pace = if daily_pace.is_finite() {
        daily_pace.max(0.0)
    } else {
        0.0
    };
    let mut ahead = BTreeMap::new();
    if n < FORECAST_MIN_MONTHS_FOR_TREND {
        for step in 1..=FORECAST_MONTHS_AHEAD {
            let month = add_month_text(current_month, step);
            let days = f64::from(days_in_month_text(&month));
            ahead.insert(month, round_cents(pace * days));
        }
        return ahead;
    }
    // Each month's daily average, so a February is not a dip.
    let points: Vec<(f64, f64)> = history
        .iter()
        .enumerate()
        .map(|(index, (month, amount))| {
            (index as f64, amount / f64::from(days_in_month_text(month)))
        })
        .collect();
    let (raw_slope, raw_intercept) = fit_trend(&points);
    let raw_at = |x: f64| raw_intercept + raw_slope * x;
    let mut seasonal: Option<HashMap<String, f64>> = None;
    if n >= FORECAST_MIN_MONTHS_FOR_SEASON {
        let last_year: Vec<(f64, f64, &str)> = points
            .iter()
            .zip(history.iter())
            .skip(n - 12)
            .map(|((x, y), (month, _))| (*x, *y, month.as_str()))
            .collect();
        if last_year.iter().all(|(x, _, _)| raw_at(*x) > 0.0) {
            let ratios: Vec<f64> = last_year.iter().map(|(x, y, _)| y / raw_at(*x)).collect();
            let mean = ratios.iter().sum::<f64>() / ratios.len() as f64;
            if mean > 0.0 {
                seasonal = Some(
                    last_year
                        .iter()
                        .zip(ratios.iter())
                        .map(|((_, _, month), ratio)| {
                            (
                                month.get(5..7).unwrap_or_default().to_string(),
                                ratio / mean,
                            )
                        })
                        .collect(),
                );
            }
        }
    }
    let factor_of = |month: &str| -> f64 {
        seasonal
            .as_ref()
            .and_then(|factors| factors.get(month.get(5..7).unwrap_or_default()))
            .copied()
            .filter(|factor| *factor != 0.0 && !factor.is_nan())
            .unwrap_or(1.0)
    };
    let (slope, intercept) = if seasonal.is_some() {
        fit_trend(
            &points
                .iter()
                .zip(history.iter())
                .map(|((x, y), (month, _))| (*x, y / factor_of(month)))
                .collect::<Vec<_>>(),
        )
    } else {
        (raw_slope, raw_intercept)
    };
    for step in 1..=FORECAST_MONTHS_AHEAD {
        let month = add_month_text(current_month, step);
        // This month is x = n; the first month ahead x = n + 1.
        let x = n as f64 + f64::from(step);
        let level = (intercept + slope * x).max(0.0);
        let amount = level * factor_of(&month) * f64::from(days_in_month_text(&month));
        ahead.insert(month, round_cents(amount));
    }
    ahead
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn date(text: &str) -> Result<NaiveDate, Box<dyn std::error::Error>> {
        from_day(text).ok_or_else(|| format!("not a day: {text}").into())
    }

    fn totals(days: &[(&str, f64)]) -> DailyTotals {
        days.iter().map(|(d, a)| ((*d).to_string(), *a)).collect()
    }

    #[test]
    fn the_month_is_projected_at_the_last_full_weeks_pace() -> TestResult {
        let today = date("2026-11-20")?;
        let mut days = Vec::new();
        for day in 1..=19 {
            days.push((format!("2026-11-{day:02}"), 10.0));
        }
        let daily: DailyTotals = days.into_iter().collect();
        let month = project_month_cost(&daily, today);
        assert!((month.month_to_date - 190.0).abs() < 1e-9);
        // 19 days reported; 11 left at 10 a day.
        assert!((month.projected_month - 300.0).abs() < 1e-9);
        assert_eq!(month.latest_day.as_deref(), Some("2026-11-19"));
        assert_eq!(month.daily_pace, Some(10.0));
        Ok(())
    }

    #[test]
    fn a_month_with_no_costs_read_is_nothing() -> TestResult {
        let month = project_month_cost(&DailyTotals::new(), date("2026-11-20")?);
        assert_eq!(month, MonthProjection::default());
        Ok(())
    }

    #[test]
    fn the_pace_is_the_days_before_the_newest_one() -> TestResult {
        // Last month's days count to the pace, not to the month.
        let daily = totals(&[
            ("2026-10-30", 20.0),
            ("2026-10-31", 20.0),
            ("2026-11-01", 5.0),
        ]);
        let month = project_month_cost(&daily, date("2026-11-01")?);
        assert!((month.month_to_date - 5.0).abs() < 1e-9);
        assert!((month.projected_month - (5.0 + 20.0 * 29.0)).abs() < 1e-9);
        Ok(())
    }

    #[test]
    fn a_day_far_above_its_usual_is_unusual() {
        let mut totals = DailyServiceTotals::new();
        for day in 1..=14 {
            totals.insert(
                format!("2026-11-{day:02}"),
                BTreeMap::from([
                    ("Amazon EC2".to_string(), 1000.0),
                    ("AWS Lambda".to_string(), 5.0),
                ]),
            );
        }
        // The whole day is not 1.5 times its usual; Lambda's is far above its own.
        totals.insert(
            "2026-11-15".to_string(),
            BTreeMap::from([
                ("Amazon EC2".to_string(), 1000.0),
                ("AWS Lambda".to_string(), 80.0),
            ]),
        );
        totals.insert(
            "2026-11-16".to_string(),
            BTreeMap::from([("Amazon EC2".to_string(), 1000.0)]),
        );
        let found = find_anomalies(&totals, Some("2026-11-16"));
        assert_eq!(found.len(), 1);
        assert_eq!(
            found.first().map(|a| a.service.as_str()),
            Some("AWS Lambda")
        );
        assert_eq!(found.first().map(|a| a.day.as_str()), Some("2026-11-15"));
    }

    #[test]
    fn a_run_of_unusual_days_starts_once() {
        let anomaly = |day: &str, service: &str| CostAnomaly {
            day: day.to_string(),
            service: service.to_string(),
            amount: 50.0,
            usual: 5.0,
        };
        let grouped = group_by_day(&[
            anomaly("2026-11-19", "S3"),
            anomaly("2026-11-18", "S3"),
            anomaly("2026-11-19", "EC2"),
        ]);
        assert_eq!(grouped.first().map(|g| g.day.as_str()), Some("2026-11-19"));
        let started = started_anomalies(&grouped);
        assert_eq!(started.len(), 2);
        assert_eq!(
            started.first().map(|g| g.anomalies.len()),
            Some(1),
            "S3 ran high the day before"
        );
    }

    #[test]
    fn a_stored_anomaly_reads_back_or_not_at_all() {
        let read = CostAnomaly::read(
            &json!({"day": "2026-11-03", "service": "S3", "amount": "12", "usual": 2}),
        );
        assert_eq!(read.map(|a| a.amount), Some(12.0));
        assert_eq!(
            CostAnomaly::read(&json!({"day": "2026-11-3", "amount": 1, "usual": 0})),
            None
        );
        assert_eq!(
            CostAnomaly::read(&json!({"day": "2026-11-03", "amount": 0, "usual": 0})),
            None
        );
    }

    #[test]
    fn a_short_history_is_forecast_at_the_pace() {
        let history = BTreeMap::from([("2026-10".to_string(), 300.0)]);
        let ahead = forecast_months_ahead(&history, "2026-11", 10.0);
        assert_eq!(ahead.len(), 12);
        assert_eq!(ahead.get("2026-12"), Some(&310.0));
        assert_eq!(ahead.get("2027-02"), Some(&280.0));
    }

    #[test]
    fn a_steady_history_is_forecast_on_its_trend() {
        let history: BTreeMap<String, f64> = (1..=6)
            .map(|m| {
                (
                    format!("2026-{m:02}"),
                    f64::from(days_in_month_text(&format!("2026-{m:02}"))) * 10.0,
                )
            })
            .collect();
        let ahead = forecast_months_ahead(&history, "2026-07", 0.0);
        assert_eq!(ahead.get("2026-08"), Some(&310.0));
    }

    #[test]
    fn months_count_on() {
        assert_eq!(add_month_text("2026-12", 1), "2027-01");
        assert_eq!(add_month_text("2026-01", -1), "2025-12");
        assert_eq!(days_in_month_text("2028-02"), 29);
        assert!(CostBasis::Net.column_for("usd") == "netCostInUsd");
        assert!(CostBasis::Billed.column_for("EUR") == "cost");
    }
}
