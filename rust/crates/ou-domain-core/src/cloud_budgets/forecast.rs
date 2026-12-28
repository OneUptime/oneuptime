//! What cloud spend is on course to cost, month by month (Node's `CloudCostForecast`, #11008).
//!
//! A forecast is made from the months OneUptime keeps and says how it was made:
//!
//! - this month: what it cost so far, and the rest of it at the pace of the last full week;
//! - each month ahead, from the full months before this one: with fewer than 3 of them, the
//!   last full week's pace carried forward ([`Method::Pace`], no range claimed); from 3, a
//!   robust trend through them ([`Method::Trend`], the Theil-Sen line through each month's
//!   daily average); from 12, the trend and each calendar month's seasonal factor
//!   ([`Method::TrendAndSeason`]);
//! - a likely range around each month ahead: how far the past months fell from their trend
//!   (1.4826 times the median absolute deviation of their relative errors, never under 5%),
//!   scaled for an 80% range by Student's t, and widened further from the months it was made
//!   from. A month's seasonal factor adds one month's error of its own.
//!
//! Months a scope had no spend in before its first one are left out. A growth what-if scales
//! every month ahead from the month it names ([`apply_growth`]).

use super::words::round_cents;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

/// How many months ahead a forecast says, unless asked for fewer or more.
pub const MONTHS_AHEAD: i64 = 12;
/// The most months ahead a forecast says.
pub const MAX_MONTHS_AHEAD: i64 = 24;
/// Full months a trend is forecast from.
pub const MIN_MONTHS_FOR_TREND: usize = 3;
/// Full months a season is forecast from: a year.
pub const MIN_MONTHS_FOR_SEASON: usize = 12;
/// The share of months the likely range is made to hold, in percent.
pub const CONFIDENCE_PERCENT: i64 = 80;
/// The least spread a forecast claims, as a share of a month: 5%.
pub const MIN_SPREAD: f64 = 0.05;
/// The growth a what-if may ask, in percent.
pub const MIN_GROWTH_PERCENT: f64 = -100.0;
/// The most growth a what-if may ask, in percent.
pub const MAX_GROWTH_PERCENT: f64 = 1000.0;
/// The average month, in days: what a trend's daily change is a month of.
pub const DAYS_PER_MONTH: f64 = 30.436875;

/// Student's t at 0.9 - the upper bound of an 80% range - by degrees of freedom, 1 to 12.
const T_80: [f64; 12] = [
    3.078, 1.886, 1.638, 1.533, 1.476, 1.44, 1.415, 1.397, 1.383, 1.372, 1.363, 1.356,
];

/// How a forecast was made (`CloudCostForecastMethod`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    /// The last full week's pace carried forward.
    Pace,
    /// A robust trend through the full months.
    Trend,
    /// The trend and each calendar month's seasonal factor.
    TrendAndSeason,
}

impl Method {
    /// How the API says it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pace => "pace",
            Self::Trend => "trend",
            Self::TrendAndSeason => "trendAndSeason",
        }
    }
}

/// What a month of a forecast is (`CloudCostForecastMonthKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MonthKind {
    /// A full month before this one, as it cost.
    Actual,
    /// This month: so far, and the rest at the last full week's pace.
    Current,
    /// A month ahead, as forecast.
    Forecast,
}

impl MonthKind {
    /// How the API says it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Actual => "actual",
            Self::Current => "current",
            Self::Forecast => "forecast",
        }
    }
}

/// One month of a forecast (`CloudCostForecastMonth`).
#[derive(Debug, Clone, PartialEq)]
pub struct ForecastMonth {
    /// "2026-12".
    pub month: String,
    /// What it is.
    pub kind: MonthKind,
    /// What it cost, is on course to cost, or is forecast to.
    pub amount: f64,
    /// This month so far (current).
    pub spent: Option<f64>,
    /// The likely range (forecast; none for the pace method).
    pub low: Option<f64>,
    /// The likely range's top.
    pub high: Option<f64>,
}

/// A what-if: every month ahead from `from_month` grows by `percent`.
#[derive(Debug, Clone, PartialEq)]
pub struct Growth {
    /// In percent: 20 for "grows 20%", -10 for "falls 10%".
    pub percent: f64,
    /// The first month it applies to, "2027-01".
    pub from_month: String,
}

/// A forecast (`CloudCostForecast`).
#[derive(Debug, Clone, PartialEq)]
pub struct Forecast {
    /// How it was made.
    pub method: Method,
    /// The full months it was made from.
    pub months_of_history: usize,
    /// The first of them.
    pub history_from: Option<String>,
    /// The last of them.
    pub history_to: Option<String>,
    /// How much a month's spend changes from one month to the next, on the trend.
    pub trend_per_month: Option<f64>,
    /// Each calendar month's seasonal factor, "01" to "12".
    pub seasonal_factors: Option<BTreeMap<String, f64>>,
    /// The share of months the range holds, in percent.
    pub confidence_percent: i64,
    /// The last full week's daily average.
    pub daily_pace: f64,
    /// The full months it was made from, this month, then each month ahead, in order.
    pub months: Vec<ForecastMonth>,
    /// A what-if applied.
    pub growth: Option<Growth>,
}

/// A number as JavaScript's JSON writes it: a whole one without a fraction.
fn number_json(number: f64) -> Value {
    if number.fract() == 0.0 && number.abs() < 1e15 {
        json!(number as i64)
    } else {
        json!(number)
    }
}

impl Forecast {
    /// As the API answers it.
    pub fn to_json(&self) -> Value {
        let mut forecast = Map::new();
        forecast.insert("method".to_string(), json!(self.method.as_str()));
        forecast.insert("monthsOfHistory".to_string(), json!(self.months_of_history));
        if let Some(from) = &self.history_from {
            forecast.insert("historyFrom".to_string(), json!(from));
        }
        if let Some(to) = &self.history_to {
            forecast.insert("historyTo".to_string(), json!(to));
        }
        if let Some(trend) = self.trend_per_month {
            forecast.insert("trendPerMonth".to_string(), number_json(trend));
        }
        if let Some(factors) = &self.seasonal_factors {
            forecast.insert(
                "seasonalFactors".to_string(),
                Value::Object(
                    factors
                        .iter()
                        .map(|(month, factor)| (month.clone(), json!(factor)))
                        .collect(),
                ),
            );
        }
        forecast.insert(
            "confidencePercent".to_string(),
            json!(self.confidence_percent),
        );
        forecast.insert("dailyPace".to_string(), number_json(self.daily_pace));
        forecast.insert(
            "months".to_string(),
            Value::Array(
                self.months
                    .iter()
                    .map(|month| {
                        let mut entry = Map::new();
                        entry.insert("month".to_string(), json!(month.month));
                        entry.insert("kind".to_string(), json!(month.kind.as_str()));
                        entry.insert("amount".to_string(), number_json(month.amount));
                        if let Some(spent) = month.spent {
                            entry.insert("spent".to_string(), number_json(spent));
                        }
                        if let Some(low) = month.low {
                            entry.insert("low".to_string(), number_json(low));
                        }
                        if let Some(high) = month.high {
                            entry.insert("high".to_string(), number_json(high));
                        }
                        Value::Object(entry)
                    })
                    .collect(),
            ),
        );
        if let Some(growth) = &self.growth {
            forecast.insert(
                "growth".to_string(),
                json!({"percent": number_json(growth.percent), "fromMonth": growth.from_month}),
            );
        }
        Value::Object(forecast)
    }

    /// `getCloudCostForecastByMonth`: the months ahead, "2026-12" -> amount.
    pub fn by_month(&self) -> BTreeMap<String, f64> {
        self.months
            .iter()
            .filter(|month| month.kind == MonthKind::Forecast)
            .map(|month| (month.month.clone(), month.amount))
            .collect()
    }
}

/// `getCloudCostForecastQuantile`.
pub fn quantile(degrees_of_freedom: i64) -> f64 {
    let index = usize::try_from(degrees_of_freedom.max(1) - 1).unwrap_or(0);
    T_80.get(index).copied().unwrap_or(1.282)
}

/// `isCloudCostMonth`: "2026-12".
pub fn is_month(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 7
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            4 => *byte == b'-',
            _ => byte.is_ascii_digit(),
        })
        && value
            .get(5..7)
            .and_then(|month| month.parse::<u32>().ok())
            .is_some_and(|month| (1..=12).contains(&month))
}

/// `addCloudCostMonths`.
pub fn add_months(month: &str, count: i64) -> String {
    let year: i64 = month.get(0..4).and_then(|y| y.parse().ok()).unwrap_or(1970);
    let number: i64 = month.get(5..7).and_then(|m| m.parse().ok()).unwrap_or(1);
    let total = year * 12 + (number - 1) + count;
    format!(
        "{:04}-{:02}",
        total.div_euclid(12),
        total.rem_euclid(12) + 1
    )
}

/// `getCloudCostMonthDays`.
pub fn month_days(month: &str) -> f64 {
    let year: i32 = month.get(0..4).and_then(|y| y.parse().ok()).unwrap_or(1970);
    let number: u32 = month.get(5..7).and_then(|m| m.parse().ok()).unwrap_or(1);
    let first = chrono::NaiveDate::from_ymd_opt(year, number, 1);
    let next = if number == 12 {
        chrono::NaiveDate::from_ymd_opt(year + 1, 1, 1)
    } else {
        chrono::NaiveDate::from_ymd_opt(year, number + 1, 1)
    };
    match (first, next) {
        (Some(first), Some(next)) => (next - first).num_days() as f64,
        _ => 30.0,
    }
}

/// `getCloudCostForecastMedian`.
pub fn median(values: &[f64]) -> f64 {
    let mut sorted: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
    if sorted.is_empty() {
        return 0.0;
    }
    sorted.sort_by(f64::total_cmp);
    let middle = sorted.len() / 2;
    if sorted.len() % 2 == 1 {
        sorted[middle]
    } else {
        (sorted[middle - 1] + sorted[middle]) / 2.0
    }
}

/// `fitCloudCostTrend`: the Theil-Sen line through points.
pub fn fit_trend(points: &[(f64, f64)]) -> (f64, f64) {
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

/// `getCloudCostForecastSpread`: 1.4826 times the median absolute deviation, at least 5%.
pub fn spread(errors: &[f64]) -> f64 {
    if errors.is_empty() {
        return MIN_SPREAD;
    }
    let center = median(errors);
    let deviation = median(
        &errors
            .iter()
            .map(|e| (e - center).abs())
            .collect::<Vec<_>>(),
    );
    MIN_SPREAD.max(1.4826 * deviation)
}

/// `getCloudCostForecastHistory`: every month from the first one with spend up to the month
/// before this one, in order; a month the history does not name cost nothing.
pub fn history(entries: &BTreeMap<String, f64>, current_month: &str) -> Vec<(String, f64)> {
    let mut amounts: BTreeMap<&str, f64> = BTreeMap::new();
    for (month, amount) in entries {
        if is_month(month) && month.as_str() < current_month {
            *amounts.entry(month.as_str()).or_insert(0.0) +=
                if amount.is_finite() { *amount } else { 0.0 };
        }
    }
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
        months.push((
            month.clone(),
            round_cents(amounts.get(month.as_str()).copied().unwrap_or(0.0)),
        ));
        month = add_months(&month, 1);
    }
    months
}

/// This month, as a forecast is made from it.
#[derive(Debug, Clone, Copy)]
pub struct Current<'a> {
    /// "2026-12".
    pub month: &'a str,
    /// What it cost so far.
    pub spent: f64,
    /// What it is on course to cost.
    pub projected: f64,
    /// The last full week's daily average.
    pub daily_pace: f64,
}

/// `forecastCloudCosts`.
pub fn forecast(
    entries: &BTreeMap<String, f64>,
    current: Current<'_>,
    months_ahead: Option<i64>,
) -> Forecast {
    let months_ahead = months_ahead
        .filter(|ahead| *ahead != 0)
        .unwrap_or(MONTHS_AHEAD)
        .clamp(1, MAX_MONTHS_AHEAD);
    let history = history(entries, current.month);
    let n = history.len();
    let finite = |value: f64| if value.is_finite() { value } else { 0.0 };
    let daily_pace = finite(current.daily_pace).max(0.0);
    let mut months: Vec<ForecastMonth> = history
        .iter()
        .map(|(month, amount)| ForecastMonth {
            month: month.clone(),
            kind: MonthKind::Actual,
            amount: *amount,
            spent: None,
            low: None,
            high: None,
        })
        .collect();
    months.push(ForecastMonth {
        month: current.month.to_string(),
        kind: MonthKind::Current,
        amount: round_cents(finite(current.projected).max(0.0)),
        spent: Some(round_cents(finite(current.spent).max(0.0))),
        low: None,
        high: None,
    });
    let base = |method: Method, months: Vec<ForecastMonth>| Forecast {
        method,
        months_of_history: n,
        history_from: history.first().map(|(month, _)| month.clone()),
        history_to: history.last().map(|(month, _)| month.clone()),
        trend_per_month: None,
        seasonal_factors: None,
        confidence_percent: CONFIDENCE_PERCENT,
        daily_pace: round_cents(daily_pace),
        months,
        growth: None,
    };
    if n < MIN_MONTHS_FOR_TREND {
        for ahead in 1..=months_ahead {
            let month = add_months(current.month, ahead);
            let amount = round_cents(daily_pace * month_days(&month));
            months.push(ForecastMonth {
                month,
                kind: MonthKind::Forecast,
                amount,
                spent: None,
                low: None,
                high: None,
            });
        }
        return base(Method::Pace, months);
    }

    // Each month's daily average, so a February is not a dip.
    let points: Vec<(f64, f64)> = history
        .iter()
        .enumerate()
        .map(|(index, (month, amount))| (index as f64, amount / month_days(month)))
        .collect();
    let (raw_slope, raw_intercept) = fit_trend(&points);
    let raw_at = |x: f64| raw_intercept + raw_slope * x;
    let mut seasonal: Option<BTreeMap<String, f64>> = None;
    if n >= MIN_MONTHS_FOR_SEASON {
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
    // The trend through the months as they would read with no season.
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
    // How far the months fell from the trend, as a share of it.
    let errors: Vec<f64> = points
        .iter()
        .filter_map(|(x, y)| {
            let expected = raw_at(*x);
            (expected > 0.0).then(|| y / expected - 1.0)
        })
        .collect();
    let spread = spread(&errors);
    let quantile = quantile(n as i64 - 2);
    let mean_x = (n as f64 - 1.0) / 2.0;
    let sum_of_squares: f64 = points
        .iter()
        .map(|(x, _)| (x - mean_x) * (x - mean_x))
        .sum();
    for ahead in 1..=months_ahead {
        let month = add_months(current.month, ahead);
        // This month is x = n; the first month ahead x = n + 1.
        let x = n as f64 + ahead as f64;
        let level = (intercept + slope * x).max(0.0);
        let amount = level * factor_of(&month) * month_days(&month);
        let leverage = 1.0 / n as f64
            + if sum_of_squares > 0.0 {
                (x - mean_x) * (x - mean_x) / sum_of_squares
            } else {
                0.0
            };
        let width = quantile
            * spread
            * (1.0 + leverage + if seasonal.is_some() { 1.0 } else { 0.0 }).sqrt();
        months.push(ForecastMonth {
            month,
            kind: MonthKind::Forecast,
            amount: round_cents(amount),
            spent: None,
            low: Some(round_cents((amount * (1.0 - width)).max(0.0))),
            high: Some(round_cents(amount * (1.0 + width))),
        });
    }
    let method = if seasonal.is_some() {
        Method::TrendAndSeason
    } else {
        Method::Trend
    };
    Forecast {
        trend_per_month: Some(round_cents(slope * DAYS_PER_MONTH)),
        seasonal_factors: seasonal,
        ..base(method, months)
    }
}

/// `readCloudCostForecastGrowth`: a what-if as asked; `None` when it is none or out of bounds.
pub fn read_growth(value: Option<&Value>) -> Option<Growth> {
    let record = value?.as_object()?;
    let percent = match record.get("percent") {
        Some(Value::Number(number)) => number.as_f64()?,
        Some(Value::String(text)) => text.trim().parse::<f64>().ok()?,
        _ => return None,
    };
    let from_month = record.get("fromMonth")?.as_str()?;
    if !percent.is_finite()
        || percent == 0.0
        || !(MIN_GROWTH_PERCENT..=MAX_GROWTH_PERCENT).contains(&percent)
        || !is_month(from_month)
    {
        return None;
    }
    Some(Growth {
        percent,
        from_month: from_month.to_string(),
    })
}

/// `applyCloudCostGrowth`: every month ahead from the one a what-if names grows by its percent.
pub fn apply_growth(mut forecast: Forecast, growth: Option<Growth>) -> Forecast {
    let Some(growth) = growth else {
        return forecast;
    };
    let factor = 1.0 + growth.percent / 100.0;
    for month in &mut forecast.months {
        if month.kind != MonthKind::Forecast || month.month < growth.from_month {
            continue;
        }
        month.amount = round_cents(month.amount * factor);
        month.low = month.low.map(|low| round_cents(low * factor));
        month.high = month.high.map(|high| round_cents(high * factor));
    }
    forecast.growth = Some(growth);
    forecast
}

#[cfg(test)]
mod coverage_push_tests {
    use super::*;

    #[test]
    fn forecast_pace_trend_season_growth_and_math_helpers_cover_all_branches() {
        assert_eq!(Method::Pace.as_str(), "pace");
        assert_eq!(Method::Trend.as_str(), "trend");
        assert_eq!(Method::TrendAndSeason.as_str(), "trendAndSeason");
        assert_eq!(MonthKind::Actual.as_str(), "actual");
        assert_eq!(MonthKind::Current.as_str(), "current");
        assert_eq!(MonthKind::Forecast.as_str(), "forecast");

        assert!((quantile(1) - 3.078).abs() < 1e-6);
        assert!((quantile(0) - 3.078).abs() < 1e-6);
        assert!((quantile(50) - 1.282).abs() < 1e-6);

        assert!(is_month("2026-01"));
        assert!(is_month("2026-12"));
        assert!(!is_month("2026-00"));
        assert!(!is_month("2026-13"));
        assert!(!is_month("2026/01"));
        assert!(!is_month("short"));

        assert_eq!(add_months("2026-11", 2), "2027-01");
        assert_eq!(add_months("2026-01", -1), "2025-12");
        assert_eq!(month_days("2024-02"), 29.0);
        assert_eq!(month_days("2026-02"), 28.0);
        assert_eq!(month_days("2026-12"), 31.0);
        assert_eq!(month_days("2026-99"), 30.0);
        assert_eq!(month_days("invalid"), 31.0);

        assert_eq!(median(&[]), 0.0);
        assert_eq!(median(&[f64::NAN, 10.0, 2.0, 4.0]), 4.0);
        assert_eq!(median(&[1.0, 3.0, 5.0, 7.0]), 4.0);

        assert_eq!(fit_trend(&[]), (0.0, 0.0));
        assert_eq!(fit_trend(&[(1.0, 5.0), (1.0, 5.0)]), (0.0, 5.0));
        let (slope, intercept) = fit_trend(&[(0.0, 10.0), (1.0, 12.0), (2.0, 14.0)]);
        assert!((slope - 2.0).abs() < 1e-9);
        assert!((intercept - 10.0).abs() < 1e-9);

        assert_eq!(spread(&[]), MIN_SPREAD);
        assert!(spread(&[-0.2, 0.0, 0.25, 0.5]) > MIN_SPREAD);

        // History: skips invalid, future, zero leading months, fills gaps, ignores NaN
        let mut sparse = BTreeMap::new();
        sparse.insert("bad".to_string(), 100.0);
        sparse.insert("2026-01".to_string(), 0.0);
        sparse.insert("2026-02".to_string(), 100.0);
        sparse.insert("2026-04".to_string(), f64::NAN);
        sparse.insert("2026-05".to_string(), 200.0);
        sparse.insert("2026-06".to_string(), 300.0);
        let hist = history(&sparse, "2026-06");
        assert_eq!(hist.len(), 4);
        assert_eq!(hist[0].0, "2026-02");
        assert_eq!(hist[1], ("2026-03".to_string(), 0.0));
        assert_eq!(hist[2], ("2026-04".to_string(), 0.0));
        assert!(history(&BTreeMap::new(), "2026-06").is_empty());

        let cur = Current {
            month: "2026-06",
            spent: 150.25,
            projected: 300.0,
            daily_pace: 10.0,
        };

        // 1. Pace (< 3 months history)
        let mut two = BTreeMap::new();
        two.insert("2026-04".to_string(), 280.0);
        two.insert("2026-05".to_string(), 310.0);
        let pace = forecast(&two, cur, Some(0));
        assert_eq!(pace.method, Method::Pace);
        assert_eq!(pace.months_of_history, 2);
        let pace_json = pace.to_json();
        assert_eq!(pace_json["method"], "pace");
        assert_eq!(pace.by_month().len(), MONTHS_AHEAD as usize);

        // 2. Trend (3..11 months)
        let mut six = BTreeMap::new();
        for (i, m) in [
            "2025-12", "2026-01", "2026-02", "2026-03", "2026-04", "2026-05",
        ]
        .iter()
        .enumerate()
        {
            six.insert((*m).to_string(), 1000.0 + (i as f64) * 50.0);
        }
        let trend = forecast(&six, cur, Some(4));
        assert_eq!(trend.method, Method::Trend);
        assert!(trend.trend_per_month.is_some());
        assert!(trend.seasonal_factors.is_none());
        let trend_json = trend.to_json();
        assert_eq!(trend_json["method"], "trend");

        // 3. TrendAndSeason (>= 12 months) + growth what-if
        let mut full_year = BTreeMap::new();
        let mut m = "2025-05".to_string();
        for i in 0..13 {
            let season = if i % 3 == 0 { 1.2 } else { 0.9 };
            full_year.insert(m.clone(), (1000.0 + (i as f64) * 30.0) * season);
            m = add_months(&m, 1);
        }
        let seasonal = forecast(&full_year, cur, Some(6));
        assert_eq!(seasonal.method, Method::TrendAndSeason);
        assert!(seasonal.seasonal_factors.is_some());
        let no_growth = apply_growth(seasonal.clone(), None);
        assert!(no_growth.growth.is_none());

        assert!(read_growth(None).is_none());
        assert!(read_growth(Some(&json!({"percent": 0, "fromMonth": "2026-07"}))).is_none());
        assert!(read_growth(Some(&json!({"percent": 2000, "fromMonth": "2026-07"}))).is_none());
        assert!(read_growth(Some(&json!({"percent": 15, "fromMonth": "bad"}))).is_none());
        assert!(read_growth(Some(&json!({"percent": true, "fromMonth": "2026-07"}))).is_none());
        let g_str = read_growth(Some(&json!({"percent": " 25.5 ", "fromMonth": "2026-08"})));
        assert!(g_str.is_some());
        let g_num = read_growth(Some(&json!({"percent": 20, "fromMonth": "2026-08"})));
        let grown = apply_growth(seasonal, g_num);
        assert!(grown.growth.is_some());
        let grown_json = grown.to_json();
        assert_eq!(grown_json["growth"]["fromMonth"], "2026-08");
        assert!(grown_json["seasonalFactors"].is_object());
    }
}
