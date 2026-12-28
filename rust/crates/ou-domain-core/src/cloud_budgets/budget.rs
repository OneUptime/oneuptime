//! What a cloud budget is checked over, as Node's `Types/Cloud/CloudBudget` reads it: the
//! costs it counts (its scope), the period it is for and the share of it a month is planned,
//! the period's spend on course, and the days its own rule calls unusual.

use super::costs::{
    add_days, add_months, anomaly_day, days_in_month_text, median, project_month_cost,
    start_of_month, CostAnomaly, DailyServiceTotals, DailyTotals, ANOMALY_BASELINE_DAYS,
    ANOMALY_DAYS_JUDGED, ANOMALY_MIN_HISTORY_DAYS,
};
use super::words::{from_day, locale_order, round_cents, round_cost, to_day, to_month};
use chrono::{Datelike, NaiveDate};
use serde_json::Value;
use std::collections::BTreeMap;

/// The share of a budget from which a passed threshold raises an alert rather than only
/// telling the budget's people (`CLOUD_BUDGET_ALERT_FROM_PERCENT`).
pub const ALERT_FROM_PERCENT: f64 = 100.0;

/// At least this much more than usual for a percent rule's day to be unusual.
pub const UNUSUAL_DAY_MIN_INCREASE: f64 = 10.0;

/// The highest percent above usual a rule may ask.
pub const UNUSUAL_DAY_MAX_PERCENT: f64 = 1000.0;

/// At most this many services are named of an unusual day a budget's own rule finds.
pub const UNUSUAL_DAY_SERVICES: usize = 4;

/// The costs a budget counts (`CloudBudgetScope`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BudgetScope {
    /// Every cloud account of the project.
    AllAccounts,
    /// One account.
    Account,
    /// A cost group of a cost view.
    CostGroup,
    /// The costs its filter rules match.
    Filter,
}

impl BudgetScope {
    /// `readCloudBudgetScope`: the scope as stored, or - for one written before scopes - one
    /// account when it names one, every account when it does not.
    pub fn read(scope: Option<&str>, has_cloud_account: bool) -> Self {
        let named = match scope {
            Some("allAccounts") => Some(Self::AllAccounts),
            Some("account") => Some(Self::Account),
            Some("costGroup") => Some(Self::CostGroup),
            Some("filter") => Some(Self::Filter),
            _ => None,
        };
        match named {
            Some(Self::AllAccounts) if has_cloud_account => Self::Account,
            Some(scope) => scope,
            None if has_cloud_account => Self::Account,
            None => Self::AllAccounts,
        }
    }
}

/// The period a budget is for (`CloudBudgetPeriod`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BudgetPeriod {
    /// A calendar month.
    Month,
    /// A quarter of the fiscal year.
    Quarter,
    /// The fiscal year.
    Year,
}

impl BudgetPeriod {
    /// `readCloudBudgetPeriod`: a month unless it names another.
    pub fn read(value: Option<&str>) -> Self {
        match value {
            Some("quarter") => Self::Quarter,
            Some("year") => Self::Year,
            _ => Self::Month,
        }
    }

    /// The months of the period.
    pub const fn months(self) -> i32 {
        match self {
            Self::Month => 1,
            Self::Quarter => 3,
            Self::Year => 12,
        }
    }
}

/// `readCloudBudgetFiscalYearStartMonth`: a month from 1 to 12, January otherwise.
pub fn read_fiscal_year_start_month(value: Option<i64>) -> i32 {
    match value {
        Some(month) if (1..=12).contains(&month) => i32::try_from(month).unwrap_or(1),
        _ => 1,
    }
}

/// How a yearly budget's amount is planned over its months (`CloudBudgetPlanSplit`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanSplit {
    /// For the whole year.
    None,
    /// Split equally by month.
    Equal,
    /// An amount for each month.
    ByMonth,
}

impl PlanSplit {
    /// `readCloudBudgetPlanSplit`.
    pub fn read(value: Option<&str>) -> Self {
        match value {
            Some("equal") => Self::Equal,
            Some("byMonth") => Self::ByMonth,
            _ => Self::None,
        }
    }
}

/// Some months in a row (`CloudBudgetMonthsWindow`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonthsWindow {
    /// Its first day.
    pub start: NaiveDate,
    /// Its last day.
    pub last_day: NaiveDate,
    /// Its months, "2026-11", in order.
    pub months: Vec<String>,
    /// What its alerts are kept apart by: "2026-11", or "2026-10/3" for a window of three
    /// months from October.
    pub key: String,
}

fn months_window_from(start: NaiveDate, count: i32) -> MonthsWindow {
    let months: Vec<String> = (0..count).map(|i| to_month(add_months(start, i))).collect();
    let first = months.first().cloned().unwrap_or_else(|| to_month(start));
    MonthsWindow {
        start,
        last_day: add_days(add_months(start, count), -1),
        key: format!("{first}/{count}"),
        months,
    }
}

/// Whether the window called `key` ([`MonthsWindow::key`]) is over on `today`. What names no window
/// is.
pub(super) fn is_window_over(key: &str, today: NaiveDate) -> bool {
    let (first_month, months) = key.split_once('/').unwrap_or((key, "1"));
    let start = from_day(&format!("{first_month}-01"));
    match (start, months.parse()) {
        (Some(start), Ok(months)) => add_months(start, months) <= today,
        _ => true,
    }
}

/// A budget's period now (`CloudBudgetPeriodWindow`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeriodWindow {
    /// The period.
    pub period: BudgetPeriod,
    /// Its months.
    pub window: MonthsWindow,
}

/// `getCloudBudgetPeriodWindow`: the month, quarter or fiscal year `today` is in.
pub fn period_window(
    period: BudgetPeriod,
    fiscal_year_start_month: i32,
    today: NaiveDate,
) -> PeriodWindow {
    let this_month = start_of_month(today);
    if period == BudgetPeriod::Month {
        return PeriodWindow {
            period,
            window: MonthsWindow {
                start: this_month,
                last_day: add_days(add_months(this_month, 1), -1),
                months: vec![to_month(this_month)],
                key: to_month(this_month),
            },
        };
    }
    let month = i32::try_from(this_month.month()).unwrap_or(1);
    let months_into_year = (month - fiscal_year_start_month + 12).rem_euclid(12);
    let count = period.months();
    let months_into_period = months_into_year % count;
    PeriodWindow {
        period,
        window: months_window_from(add_months(this_month, -months_into_period), count),
    }
}

/// `readCloudBudgetMonthlyPlan`: twelve amounts of none below zero, each to the cent.
pub fn read_monthly_plan(value: Option<&Value>) -> Option<Vec<f64>> {
    let entries = value?.as_array()?;
    if entries.len() != 12 {
        return None;
    }
    let mut plan = Vec::with_capacity(12);
    for entry in entries {
        let amount = match entry {
            Value::String(text) if !text.trim().is_empty() => {
                ou_model_hooks::js::string_to_number(text.trim())
            }
            Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
            _ => f64::NAN,
        };
        if !amount.is_finite() || amount < 0.0 {
            return None;
        }
        plan.push(round_cents(amount));
    }
    Some(plan)
}

/// `splitCloudBudgetAmountEqually`: in cents, the last part taking what is left over.
pub fn split_equally(amount: f64, parts: usize) -> Vec<f64> {
    if parts == 0 {
        return Vec::new();
    }
    let cents = ou_model_hooks::js::round(amount * 100.0);
    let each = (cents / parts as f64).floor();
    let mut split = vec![each / 100.0; parts];
    if let Some(last) = split.last_mut() {
        *last = (cents - each * (parts as f64 - 1.0)) / 100.0;
    }
    split
}

/// `getCloudBudgetMonthlyPlan`: a yearly budget's amount for each of its months, when it is
/// split into months.
pub fn monthly_plan(
    period: BudgetPeriod,
    amount: f64,
    split: PlanSplit,
    plan: Option<&Value>,
) -> Option<Vec<f64>> {
    if period != BudgetPeriod::Year {
        return None;
    }
    match split {
        PlanSplit::Equal => Some(split_equally(
            if amount.is_finite() { amount } else { 0.0 },
            12,
        )),
        PlanSplit::ByMonth => read_monthly_plan(plan),
        PlanSplit::None => None,
    }
}

/// What a budget is checked over now (`CloudBudgetCheckWindow`): its period, or - for a
/// yearly budget split into months - this month, at its share.
#[derive(Debug, Clone, PartialEq)]
pub struct CheckWindow {
    /// The months checked.
    pub window: MonthsWindow,
    /// The period they are of.
    pub period: PeriodWindow,
    /// What the months may cost.
    pub amount: f64,
    /// Whether this is one month of a yearly plan.
    pub is_plan_month: bool,
    /// The yearly plan, month by month.
    pub plan: Option<Vec<f64>>,
}

/// `getCloudBudgetCheckWindow`.
pub fn check_window(
    period: BudgetPeriod,
    fiscal_year_start_month: i32,
    amount: f64,
    split: PlanSplit,
    plan: Option<&Value>,
    today: NaiveDate,
) -> CheckWindow {
    let period_window = period_window(period, fiscal_year_start_month, today);
    let amount = if amount.is_finite() { amount } else { 0.0 };
    let Some(plan) = monthly_plan(period_window.period, amount, split, plan) else {
        return CheckWindow {
            window: period_window.window.clone(),
            period: period_window,
            amount,
            is_plan_month: false,
            plan: None,
        };
    };
    let this_month = start_of_month(today);
    let index = period_window
        .window
        .months
        .iter()
        .position(|month| *month == to_month(this_month))
        .unwrap_or(0);
    CheckWindow {
        window: months_window_from(this_month, 1),
        period: period_window,
        amount: plan.get(index).copied().unwrap_or(0.0),
        is_plan_month: true,
        plan: Some(plan),
    }
}

impl CheckWindow {
    /// `getCloudBudgetWindowNoun`: what an alert calls the window.
    pub fn noun(&self) -> &'static str {
        if self.is_plan_month {
            return "month";
        }
        match self.period.period {
            BudgetPeriod::Quarter => "quarter",
            BudgetPeriod::Year => "year",
            BudgetPeriod::Month => "month",
        }
    }
}

/// A window's spend so far and on course (`CloudBudgetWindowSpend`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WindowSpend {
    /// Spent so far in the window.
    pub spent: f64,
    /// On course for the window.
    pub projected: f64,
    /// This month so far.
    pub month_spent: f64,
    /// This month on course.
    pub month_projected: f64,
    /// The pace the days left were projected at.
    pub daily_pace: f64,
    /// The newest day read.
    pub latest_day: Option<String>,
}

/// `projectCloudBudgetWindow`: the months before this one as they cost, this one so far and
/// on course, and those after it as forecast - or, without a forecast, at this month's pace.
pub fn project_window(
    window: &MonthsWindow,
    today: NaiveDate,
    past_months: &BTreeMap<String, f64>,
    daily_totals: &DailyTotals,
    later_months: Option<&BTreeMap<String, f64>>,
) -> WindowSpend {
    let this_month = to_month(today);
    let month = project_month_cost(daily_totals, today);
    let daily_pace = month.daily_pace.unwrap_or(0.0);
    let mut spent = 0.0;
    let mut projected = 0.0;
    for window_month in &window.months {
        if *window_month < this_month {
            let amount = past_months.get(window_month).copied().unwrap_or(0.0);
            spent += amount;
            projected += amount;
            continue;
        }
        if *window_month == this_month {
            spent += month.month_to_date;
            projected += month.projected_month;
            continue;
        }
        projected += match later_months.and_then(|later| later.get(window_month)) {
            Some(forecast) => *forecast,
            None => daily_pace * f64::from(days_in_month_text(window_month)),
        };
    }
    WindowSpend {
        spent: round_cents(spent),
        projected: round_cents(projected),
        month_spent: round_cents(month.month_to_date),
        month_projected: round_cents(month.projected_month),
        daily_pace,
        latest_day: month.latest_day,
    }
}

/// `isCloudBudgetNoticeOnly`: a threshold below 100% tells the budget's people, when it has
/// any who may read it, instead of raising an alert.
pub fn is_notice_only(threshold: f64, has_people_to_notify: bool) -> bool {
    has_people_to_notify && threshold < ALERT_FROM_PERCENT
}

/// How a budget's own rule measures an unusual day (`CloudBudgetUnusualDayUnit`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnusualDayUnit {
    /// An amount above the usual day.
    Amount,
    /// A percent above the usual day.
    Percent,
}

/// A budget's own rule of an unusual day (`CloudBudgetUnusualDayRule`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UnusualDayRule {
    /// How the threshold is measured.
    pub unit: UnusualDayUnit,
    /// How far above its usual a day is unusual.
    pub threshold: f64,
}

/// `readCloudBudgetUnusualDayRule`: the rule a budget set, when it set one above zero.
pub fn read_unusual_day_rule(threshold: Option<f64>, unit: Option<&str>) -> Option<UnusualDayRule> {
    let threshold = threshold.filter(|t| t.is_finite() && *t > 0.0)?;
    let unit = match unit {
        Some("percent") => UnusualDayUnit::Percent,
        _ => UnusualDayUnit::Amount,
    };
    Some(UnusualDayRule {
        unit,
        threshold: match unit {
            UnusualDayUnit::Percent => threshold.min(UNUSUAL_DAY_MAX_PERCENT),
            UnusualDayUnit::Amount => round_cents(threshold),
        },
    })
}

/// `isCloudBudgetUnusualDay`.
pub fn is_unusual_day(rule: &UnusualDayRule, amount: f64, usual: f64) -> bool {
    let increase = amount - usual;
    match rule.unit {
        UnusualDayUnit::Amount => increase >= rule.threshold,
        UnusualDayUnit::Percent => {
            usual > 0.0
                && increase >= UNUSUAL_DAY_MIN_INCREASE
                && increase / usual * 100.0 >= rule.threshold
        }
    }
}

/// `findCloudBudgetUnusualDays`: the days of the scope its own rule calls unusual, newest
/// first, each with the services that ran above their usual, most above first.
pub fn find_unusual_days(
    totals: &DailyServiceTotals,
    latest_day: Option<&str>,
    rule: &UnusualDayRule,
) -> Vec<CostAnomaly> {
    let Some(newest) = anomaly_day(latest_day).and_then(|day| from_day(&day)) else {
        return Vec::new();
    };
    let day_total = |day: &str| -> f64 { totals.get(day).map_or(0.0, |s| s.values().sum()) };
    let first_cost_day = totals
        .keys()
        .filter(|day| day_total(day) > 0.0)
        .min()
        .cloned();
    let mut anomalies = Vec::new();
    for back in 0..ANOMALY_DAYS_JUDGED {
        let judged = add_days(newest, -back);
        let day = to_day(judged);
        let baseline: Vec<String> = (1..=ANOMALY_BASELINE_DAYS)
            .rev()
            .map(|before| to_day(add_days(judged, -before)))
            .filter(|d| {
                first_cost_day
                    .as_deref()
                    .is_some_and(|first| d.as_str() >= first)
            })
            .collect();
        if baseline.len() < ANOMALY_MIN_HISTORY_DAYS {
            continue;
        }
        let amount = day_total(&day);
        let usual = median(&baseline.iter().map(|d| day_total(d)).collect::<Vec<_>>());
        if !is_unusual_day(rule, amount, usual) {
            continue;
        }
        anomalies.push(CostAnomaly {
            day: day.clone(),
            service: String::new(),
            amount: round_cost(amount),
            usual: round_cost(usual),
        });
        let mut services = Vec::new();
        if let Some(day_services) = totals.get(&day) {
            for (service, service_amount) in day_services {
                let service_usual = median(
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
                if !service.is_empty() && service_amount - service_usual >= 0.01 {
                    services.push(CostAnomaly {
                        day: day.clone(),
                        service: service.clone(),
                        amount: round_cost(*service_amount),
                        usual: round_cost(service_usual),
                    });
                }
            }
        }
        services.sort_by(|a, b| {
            (b.amount - b.usual)
                .total_cmp(&(a.amount - a.usual))
                .then_with(|| locale_order(&a.service, &b.service))
        });
        services.truncate(UNUSUAL_DAY_SERVICES);
        anomalies.extend(services);
    }
    anomalies
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn date(text: &str) -> Result<NaiveDate, Box<dyn std::error::Error>> {
        from_day(text).ok_or_else(|| format!("not a day: {text}").into())
    }

    #[test]
    fn a_scope_reads_as_node_reads_it() {
        assert_eq!(
            BudgetScope::read(Some("filter"), false),
            BudgetScope::Filter
        );
        assert_eq!(
            BudgetScope::read(Some("allAccounts"), true),
            BudgetScope::Account
        );
        assert_eq!(BudgetScope::read(None, true), BudgetScope::Account);
        assert_eq!(
            BudgetScope::read(Some("bogus"), false),
            BudgetScope::AllAccounts
        );
        assert_eq!(
            BudgetScope::read(Some("costGroup"), true),
            BudgetScope::CostGroup
        );
    }

    #[test]
    fn periods_follow_the_fiscal_year() -> TestResult {
        let today = date("2026-11-20")?;
        let month = period_window(BudgetPeriod::Month, 1, today);
        assert_eq!(month.window.key, "2026-11");
        assert_eq!(to_day(month.window.last_day), "2026-11-30");

        let quarter = period_window(BudgetPeriod::Quarter, 1, today);
        assert_eq!(quarter.window.key, "2026-10/3");
        assert_eq!(quarter.window.months, vec!["2026-10", "2026-11", "2026-12"]);
        assert_eq!(to_day(quarter.window.last_day), "2026-12-31");

        let fiscal = period_window(BudgetPeriod::Year, 4, today);
        assert_eq!(fiscal.window.key, "2026-04/12");
        assert_eq!(to_day(fiscal.window.last_day), "2027-03-31");

        let early = period_window(BudgetPeriod::Quarter, 2, date("2026-01-15")?);
        assert_eq!(early.window.key, "2025-11/3");
        Ok(())
    }

    #[test]
    fn a_window_is_over_the_day_after_its_last() -> TestResult {
        for (key, last_day, first_day_after) in [
            ("2026-11", "2026-11-30", "2026-12-01"),
            ("2026-12/1", "2026-12-31", "2027-01-01"),
            ("2026-10/3", "2026-12-31", "2027-01-01"),
            ("2026-04/12", "2027-03-31", "2027-04-01"),
        ] {
            assert!(!is_window_over(key, date(last_day)?), "{key}");
            assert!(is_window_over(key, date(first_day_after)?), "{key}");
        }
        for no_window in ["", "soon", "2026-13", "2026-11/x"] {
            assert!(
                is_window_over(no_window, date("2026-11-20")?),
                "{no_window}"
            );
        }
        Ok(())
    }

    #[test]
    fn a_yearly_plan_checks_this_month_at_its_share() -> TestResult {
        let today = date("2026-11-20")?;
        let equal = check_window(BudgetPeriod::Year, 1, 1200.0, PlanSplit::Equal, None, today);
        assert!(equal.is_plan_month);
        assert_eq!(equal.window.key, "2026-11/1");
        assert!((equal.amount - 100.0).abs() < 1e-9);
        assert_eq!(equal.noun(), "month");

        let plan: Vec<Value> = (1..=12).map(|m| json!(m * 10)).collect();
        let by_month = check_window(
            BudgetPeriod::Year,
            1,
            0.0,
            PlanSplit::ByMonth,
            Some(&Value::Array(plan)),
            today,
        );
        assert!((by_month.amount - 110.0).abs() < 1e-9);

        let whole = check_window(BudgetPeriod::Year, 1, 1200.0, PlanSplit::None, None, today);
        assert!(!whole.is_plan_month);
        assert_eq!(whole.noun(), "year");
        assert_eq!(read_monthly_plan(Some(&json!([1, 2]))), None);
        assert_eq!(split_equally(100.0, 3), vec![33.33, 33.33, 33.34]);
        Ok(())
    }

    #[test]
    fn a_quarter_counts_its_past_months_and_forecasts_its_later_ones() -> TestResult {
        let today = date("2026-11-20")?;
        let window = period_window(BudgetPeriod::Quarter, 1, today).window;
        let past = BTreeMap::from([("2026-10".to_string(), 500.0)]);
        let daily: DailyTotals = (1..=19)
            .map(|d| (format!("2026-11-{d:02}"), 10.0))
            .collect();
        let later = BTreeMap::from([("2026-12".to_string(), 400.0)]);
        let spend = project_window(&window, today, &past, &daily, Some(&later));
        assert!((spend.spent - 690.0).abs() < 1e-9);
        assert!((spend.projected - (500.0 + 300.0 + 400.0)).abs() < 1e-9);
        let without = project_window(&window, today, &past, &daily, None);
        assert!((without.projected - (500.0 + 300.0 + 310.0)).abs() < 1e-9);
        Ok(())
    }

    #[test]
    fn a_budgets_own_rule_finds_its_unusual_days() {
        let mut totals = DailyServiceTotals::new();
        for day in 1..=14 {
            totals.insert(
                format!("2026-11-{day:02}"),
                BTreeMap::from([("S3".to_string(), 100.0)]),
            );
        }
        totals.insert(
            "2026-11-15".to_string(),
            BTreeMap::from([("S3".to_string(), 160.0)]),
        );
        totals.insert(
            "2026-11-16".to_string(),
            BTreeMap::from([("S3".to_string(), 100.0)]),
        );
        let rule = read_unusual_day_rule(Some(50.0), Some("percent"));
        let found = rule.map(|rule| find_unusual_days(&totals, Some("2026-11-16"), &rule));
        let found = found.unwrap_or_default();
        assert_eq!(found.len(), 2);
        assert_eq!(found.first().map(|a| a.service.as_str()), Some(""));
        assert_eq!(found.get(1).map(|a| a.service.as_str()), Some("S3"));
        assert!(read_unusual_day_rule(Some(0.0), None).is_none());
        assert_eq!(
            read_unusual_day_rule(Some(5000.0), Some("percent")).map(|r| r.threshold),
            Some(1000.0)
        );
        assert!(is_notice_only(80.0, true));
        assert!(!is_notice_only(100.0, true));
        assert!(!is_notice_only(80.0, false));
    }
}
