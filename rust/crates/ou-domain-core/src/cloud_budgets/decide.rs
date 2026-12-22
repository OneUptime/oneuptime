//! What a cloud budget's check decides and how its alerts read, as Node's
//! `CloudBudgetEvaluator` (`decide`, `describe`, `getFingerprint`) has it: which thresholds
//! were newly passed, whether the window is newly on course to be passed, which unusual days
//! are new, what the budget remembers of them (`alertState`), and the words of each alert.

use super::budget::{UnusualDayRule, UnusualDayUnit};
use super::costs::{
    add_days, CostAnomaly, CostBasis, ANOMALY_ACCOUNT_RATIO, ANOMALY_BASELINE_DAYS,
    ANOMALY_SERVICE_RATIO,
};
use super::words::{format_alert_day, format_amount, month_name, plural, to_day, to_fixed};
use chrono::NaiveDate;
use ou_model_hooks::js;
use serde_json::{json, Value};
use uuid::Uuid;

/// The row of an unusual day of the budget's own costs, rather than of one account's.
pub const SCOPE_ANOMALY_ROW: &str = "scope";

/// Unusual days are told at most this many days after them.
pub const ANOMALY_MAX_AGE_DAYS: i64 = 7;

/// At most this many services are named of what cost the most.
pub const ALERT_SERVICES: usize = 3;

/// What a budget remembers of its window's alerts (`CloudBudgetAlertState`).
#[derive(Debug, Clone, PartialEq)]
pub struct AlertState {
    /// The window's key: "2026-11", "2026-10/3".
    pub month: String,
    /// The thresholds passed in the window.
    pub thresholds: Vec<f64>,
    /// Whether the window was told it is on course to be passed.
    pub projection: bool,
    /// The unusual days told: "<account row>|<day>".
    pub anomalies: Vec<String>,
    /// The alerts raised in the window, resolved when it is over.
    pub alert_ids: Vec<String>,
}

impl AlertState {
    /// `readCloudBudgetAlertState`: a stored state, read back; `None` when there is none.
    pub fn read(value: Option<&Value>) -> Option<Self> {
        let record = value?.as_object()?;
        let month = record.get("month")?.as_str().filter(|m| !m.is_empty())?;
        let thresholds = record
            .get("thresholds")
            .and_then(Value::as_array)
            .map(|entries| {
                entries
                    .iter()
                    .map(js::to_number)
                    .filter(|n| n.is_finite())
                    .collect()
            })
            .unwrap_or_default();
        let anomalies = record
            .get("anomalies")
            .and_then(Value::as_array)
            .map(|entries| {
                entries
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|key| !key.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let alert_ids = record
            .get("alertIds")
            .and_then(Value::as_array)
            .map(|entries| {
                entries
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|id| Uuid::parse_str(id).is_ok())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        Some(Self {
            month: month.to_string(),
            thresholds,
            projection: record.get("projection") == Some(&Value::Bool(true)),
            anomalies,
            alert_ids,
        })
    }

    /// The state as it is stored.
    pub fn to_json(&self) -> Value {
        json!({
            "month": self.month,
            "thresholds": self.thresholds.iter().map(|t| js::number_value(*t)).collect::<Vec<_>>(),
            "projection": self.projection,
            "anomalies": self.anomalies,
            "alertIds": self.alert_ids,
        })
    }
}

/// One unusual day of an account, or of the budget's own costs (`CloudBudgetAnomalyDay`).
#[derive(Debug, Clone, PartialEq)]
pub struct AnomalyDay {
    /// The account's row id, or [`SCOPE_ANOMALY_ROW`].
    pub account_row_id: String,
    /// Where the day was: "the web account (AWS 123456789012)".
    pub account_scope: String,
    /// The day, "2026-11-19".
    pub day: String,
    /// What cost far more than usual on it.
    pub anomalies: Vec<CostAnomaly>,
}

impl AnomalyDay {
    /// `getCloudBudgetAnomalyKey`.
    pub fn key(&self) -> String {
        format!("{}|{}", self.account_row_id, self.day)
    }
}

/// An alert a check raises (`CloudBudgetAlertKind`).
#[derive(Debug, Clone, PartialEq)]
pub enum AlertKind {
    /// A threshold passed.
    Threshold(f64),
    /// The window is on course to be passed.
    Projection,
    /// A day cost far more than usual.
    Anomaly(AnomalyDay),
}

/// What a budget's scope spent (`CloudBudgetSpend`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Spend {
    /// Spent so far in the window.
    pub spent: f64,
    /// On course for the window.
    pub projected: f64,
    /// The accounts, or scopes, whose costs could be counted.
    pub accounts_counted: u32,
    /// The accounts whose costs are in another currency.
    pub accounts_in_other_currencies: u32,
    /// What cost the most, most first.
    pub top_services: Vec<(String, f64)>,
}

/// What a check decides (`CloudBudgetDecision`).
#[derive(Debug, Clone, PartialEq)]
pub struct Decision {
    /// The alerts to raise.
    pub raise: Vec<AlertKind>,
    /// What the budget remembers from now on.
    pub state: AlertState,
    /// The alerts of a window that is over, to resolve.
    pub resolve_alert_ids: Vec<String>,
}

/// `getCloudBudgetOldestAnomalyDay`: the oldest day an unusual day is still told of.
pub fn oldest_anomaly_day(today: NaiveDate) -> String {
    to_day(add_days(today, -ANOMALY_MAX_AGE_DAYS))
}

/// `getPassedCloudBudgetThresholds`: the thresholds the spend has passed, lowest first.
pub fn passed_thresholds(spent: f64, amount: f64, thresholds: &[f64]) -> Vec<f64> {
    if !amount.is_finite() || amount <= 0.0 {
        return Vec::new();
    }
    let percent = spent / amount * 100.0;
    let mut kept: Vec<f64> = Vec::new();
    for threshold in thresholds {
        if threshold.is_finite() && *threshold > 0.0 && !kept.contains(threshold) {
            kept.push(*threshold);
        }
    }
    kept.sort_by(f64::total_cmp);
    kept.into_iter().filter(|t| percent >= *t).collect()
}

/// The facts [`decide`] reads.
#[derive(Debug, Clone)]
pub struct DecideInput<'a> {
    /// What the window may cost.
    pub amount: f64,
    /// The budget's thresholds.
    pub thresholds: &'a [f64],
    /// Whether it alerts when on course to be passed.
    pub alert_on_projection: bool,
    /// Whether it alerts on an unusual day.
    pub alert_on_anomaly: bool,
    /// The unusual days found.
    pub anomaly_days: &'a [AnomalyDay],
    /// What its scope spent.
    pub spend: &'a Spend,
    /// What it remembered.
    pub state: Option<&'a AlertState>,
    /// Today.
    pub today: NaiveDate,
    /// The window's key.
    pub window_key: &'a str,
}

/// `CloudBudgetEvaluator.decide`: the alerts to raise and the state to keep. A new window
/// starts again, resolving the last one's alerts; with no costs counted nothing is raised.
pub fn decide(input: &DecideInput<'_>) -> Decision {
    let month = input.window_key.to_string();
    let is_new_month = input.state.is_none_or(|state| state.month != month);
    let resolve_alert_ids = match input.state {
        Some(state) if is_new_month => state.alert_ids.clone(),
        _ => Vec::new(),
    };
    let oldest = oldest_anomaly_day(input.today);
    let mut state = match input.state {
        Some(state) if !is_new_month => state.clone(),
        previous => AlertState {
            month: month.clone(),
            thresholds: Vec::new(),
            projection: false,
            anomalies: previous
                .map(|state| {
                    state
                        .anomalies
                        .iter()
                        .filter(|key| {
                            let day = key.rsplit('|').next().unwrap_or_default();
                            day >= oldest.as_str()
                        })
                        .cloned()
                        .collect()
                })
                .unwrap_or_default(),
            alert_ids: Vec::new(),
        },
    };
    let mut raise = Vec::new();
    if input.spend.accounts_counted == 0 {
        return Decision {
            raise,
            state,
            resolve_alert_ids,
        };
    }
    let passed = passed_thresholds(input.spend.spent, input.amount, input.thresholds);
    let newly: Vec<f64> = passed
        .iter()
        .copied()
        .filter(|t| !state.thresholds.contains(t))
        .collect();
    if let Some(highest) = newly.last() {
        raise.push(AlertKind::Threshold(*highest));
        for threshold in &newly {
            if !state.thresholds.contains(threshold) {
                state.thresholds.push(*threshold);
            }
        }
        state.thresholds.sort_by(f64::total_cmp);
    }
    if input.alert_on_projection
        && !state.projection
        && input.amount > 0.0
        && input.spend.projected >= input.amount
        && input.spend.spent < input.amount
    {
        raise.push(AlertKind::Projection);
        state.projection = true;
    }
    if input.alert_on_anomaly {
        for anomaly_day in input.anomaly_days {
            let key = anomaly_day.key();
            if anomaly_day.anomalies.is_empty() || state.anomalies.contains(&key) {
                continue;
            }
            raise.push(AlertKind::Anomaly(anomaly_day.clone()));
            state.anomalies.push(key);
        }
    }
    Decision {
        raise,
        state,
        resolve_alert_ids,
    }
}

/// `CloudBudgetEvaluator.getFingerprint`: what an alert of a budget's window is known by, so
/// one is raised once.
pub fn fingerprint(budget_id: &str, month: &str, alert: &AlertKind) -> String {
    let kind = match alert {
        AlertKind::Threshold(threshold) => {
            format!("threshold-{}", js::to_string(&js::number_value(*threshold)))
        }
        AlertKind::Projection => "projection".to_string(),
        AlertKind::Anomaly(day) => format!("anomaly-{}-{}", day.account_row_id, day.day),
    };
    format!("cloud-budget:{budget_id}:{month}:{kind}")
}

/// What an alert says of the window it is of (`CloudBudgetDescribedWindow`).
#[derive(Debug, Clone, PartialEq)]
pub struct DescribedWindow {
    /// "month", "quarter" or "year".
    pub noun: &'static str,
    /// Whether it is one month of a yearly plan.
    pub is_plan_month: bool,
    /// Its last day.
    pub last_day: NaiveDate,
    /// Whether months after this one are in it.
    pub has_later_months: bool,
    /// The yearly amount, of a plan month.
    pub year_amount: Option<f64>,
    /// The budget's own rule of an unusual day.
    pub unusual_day_rule: Option<UnusualDayRule>,
    /// What the scope as a whole is called.
    pub whole_name: Option<&'static str>,
}

/// The words of an alert.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlertWords {
    /// Its title.
    pub title: String,
    /// Its description.
    pub description: String,
    /// Its root cause: what cost the most.
    pub root_cause: Option<String>,
}

/// The facts [`describe`] reads.
#[derive(Debug, Clone)]
pub struct DescribeInput<'a> {
    /// The budget's name.
    pub budget_name: &'a str,
    /// What it counts: "every cloud account of the project".
    pub scope: &'a str,
    /// What the window may cost.
    pub amount: f64,
    /// Its currency.
    pub currency: &'a str,
    /// What was spent.
    pub spend: &'a Spend,
    /// The alert.
    pub alert: &'a AlertKind,
    /// The basis its costs are on.
    pub basis: Option<CostBasis>,
    /// Today.
    pub today: NaiveDate,
    /// The window, when the budget is checked over one of its own.
    pub window: Option<&'a DescribedWindow>,
}

/// `CLOUD_BUDGET_BASIS_WORDS`.
fn basis_words(basis: CostBasis) -> &'static str {
    match basis {
        CostBasis::Billed => "billed",
        CostBasis::Amortized => "amortized",
        CostBasis::Net => "net",
    }
}

fn window_possessive(window: &DescribedWindow) -> String {
    if window.is_plan_month {
        return format!("{}'s", month_name(window.last_day));
    }
    format!("This {}'s", window.noun)
}

fn projection_phrase(window: &DescribedWindow) -> &'static str {
    if window.has_later_months {
        "With the rest of this month at the pace of the last full week and the months after it as forecast"
    } else {
        "At the pace of the last full week"
    }
}

fn amount_phrase(window: Option<&DescribedWindow>, amount: &str, currency: &str) -> String {
    match window {
        Some(window) if window.is_plan_month => match window.year_amount {
            Some(year) => format!(
                "its {amount} share of the {} yearly budget",
                format_amount(year, currency)
            ),
            None => format!("the {amount} budget"),
        },
        _ => format!("the {amount} budget"),
    }
}

/// `describeTopServices`: "What cost the most this month: A ($1.00), B ($2.00) and C ($3.00)."
pub fn describe_top_services(
    services: &[(String, f64)],
    currency: &str,
    noun: &str,
) -> Option<String> {
    let named: Vec<String> = services
        .iter()
        .map(|(service, amount)| format!("{service} ({})", format_amount(*amount, currency)))
        .collect();
    let list = match named.as_slice() {
        [] => return None,
        [only] => only.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    };
    Some(format!("What cost the most this {noun}: {list}."))
}

/// `getAnomalyTitleSubject`: "AWS Lambda and 2 more services", or the scope.
pub fn anomaly_title_subject(day: &AnomalyDay) -> String {
    let Some(first) = day.anomalies.first().filter(|a| !a.service.is_empty()) else {
        return day.account_scope.clone();
    };
    let more = day.anomalies.len().saturating_sub(1);
    match more {
        0 => first.service.clone(),
        1 => format!("{} and 1 more service", first.service),
        _ => format!("{} and {more} more services", first.service),
    }
}

/// `describeAnomaly`: "AWS Lambda cost $80.00, 16.0 times its usual $5.00".
pub fn describe_anomaly(anomaly: &CostAnomaly, currency: &str, whole_name: &str) -> String {
    let what = if anomaly.service.is_empty() {
        whole_name
    } else {
        anomaly.service.as_str()
    };
    let amount = format_amount(anomaly.amount, currency);
    if anomaly.usual <= 0.0 {
        return format!("{what} cost {amount}, where it usually costs nothing");
    }
    let ratio = js::round(anomaly.ratio() * 10.0) / 10.0;
    format!(
        "{what} cost {amount}, {} times its usual {}",
        to_fixed(ratio, 1),
        format_amount(anomaly.usual, currency)
    )
}

/// `describeUnusualDayRule`: what a usual day is, and when a day is not.
pub fn describe_unusual_day_rule(window: Option<&DescribedWindow>, currency: &str) -> String {
    let usual =
        format!("A day's usual is the median of the {ANOMALY_BASELINE_DAYS} days before it");
    if let Some(rule) = window.and_then(|w| w.unusual_day_rule.as_ref()) {
        return match rule.unit {
            UnusualDayUnit::Percent => format!(
                "{usual}: this budget calls a day unusual at {}% above its usual, and at least {} more.",
                js::to_string(&js::number_value(rule.threshold)),
                format_amount(10.0, currency)
            ),
            UnusualDayUnit::Amount => format!(
                "{usual}: this budget calls a day unusual at {} above its usual.",
                format_amount(rule.threshold, currency)
            ),
        };
    }
    let service_ratio = js::to_string(&js::number_value(ANOMALY_SERVICE_RATIO));
    let account_ratio = js::to_string(&js::number_value(ANOMALY_ACCOUNT_RATIO));
    if window.is_some_and(|w| w.whole_name.is_some()) {
        return format!(
            "{usual}: a service is unusual at {service_ratio} times its usual day, the budget's costs as a whole at {account_ratio} times."
        );
    }
    format!(
        "{usual}: a service is unusual at {service_ratio} times its usual day, the account as a whole at {account_ratio} times."
    )
}

/// `CloudBudgetEvaluator.describe`: an alert's title, description and root cause.
pub fn describe(input: &DescribeInput<'_>) -> AlertWords {
    let spend_words = match input.basis {
        Some(basis) => format!("{} cloud spend", basis_words(basis)),
        None => "cloud spend".to_string(),
    };
    let currency = input.currency;
    let amount = format_amount(input.amount, currency);
    let spent = format_amount(input.spend.spent, currency);
    let projected = format_amount(input.spend.projected, currency);
    let percent = if input.amount > 0.0 {
        js::round(input.spend.spent / input.amount * 100.0)
    } else {
        0.0
    };
    let percent = js::to_string(&js::number_value(percent));
    let window = input.window;
    let days_left = match window {
        Some(window) => (window.last_day - input.today).num_days().max(0),
        None => {
            let days = i64::from(super::costs::days_in_month(input.today));
            let day = i64::from(chrono::Datelike::day(&input.today));
            (days - day).max(0)
        }
    };
    let noun = window.map_or("month", |w| w.noun);
    let possessive = window.map_or_else(|| "This month's".to_string(), window_possessive);
    let days = plural(days_left, "day");
    let of_the_budget = amount_phrase(window, &amount, currency);
    let how_projected = window.map_or("At the pace of the last full week", projection_phrase);
    let root_cause = describe_top_services(&input.spend.top_services, currency, noun);

    match input.alert {
        AlertKind::Anomaly(day) => {
            let whole = window.and_then(|w| w.whole_name).unwrap_or("the account as a whole");
            let named: Vec<String> = day
                .anomalies
                .iter()
                .map(|a| describe_anomaly(a, currency, whole))
                .collect();
            let list = match named.as_slice() {
                [] => String::new(),
                [only] => only.clone(),
                [rest @ .., last] => format!("{}; and {last}", rest.join("; ")),
            };
            let spend_of = if window.is_some() {
                format!("{possessive} spend")
            } else {
                "This month's spend".to_string()
            };
            AlertWords {
                title: format!(
                    "Cloud budget \"{}\": {} cost far more than usual on {}",
                    input.budget_name,
                    anomaly_title_subject(day),
                    format_alert_day(&day.day, false)
                ),
                description: format!(
                    "On {}, in {}, {list}. {} {spend_of} is {spent} of {of_the_budget} ({percent}%), on course for {projected}.",
                    format_alert_day(&day.day, true),
                    day.account_scope,
                    describe_unusual_day_rule(window, currency),
                ),
                root_cause: None,
            }
        }
        AlertKind::Threshold(threshold) => AlertWords {
            title: format!(
                "Cloud budget \"{}\" passed {}%",
                input.budget_name,
                js::to_string(&js::number_value(*threshold))
            ),
            description: format!(
                "{possessive} {spend_words} for {} is {spent} of {of_the_budget} ({percent}%), with {days} of the {noun} to go. {how_projected}, the {noun} is on course for {projected}.",
                input.scope
            ),
            root_cause,
        },
        AlertKind::Projection => {
            let in_sentence = match possessive.strip_prefix("This ") {
                Some(rest) => format!("this {rest}"),
                None => possessive.clone(),
            };
            AlertWords {
                title: format!("Cloud budget \"{}\" is on course to be passed", input.budget_name),
                description: format!(
                    "{how_projected}, {in_sentence} {spend_words} for {} is on course for {projected}, over {of_the_budget}. {spent} ({percent}%) is spent so far, with {days} to go.",
                    input.scope
                ),
                root_cause,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud_budgets::words::from_day;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn date(text: &str) -> Result<NaiveDate, Box<dyn std::error::Error>> {
        from_day(text).ok_or_else(|| format!("not a day: {text}").into())
    }

    fn spend(spent: f64, projected: f64) -> Spend {
        Spend {
            spent,
            projected,
            accounts_counted: 1,
            ..Spend::default()
        }
    }

    #[test]
    fn the_highest_newly_passed_threshold_raises_one_alert() -> TestResult {
        let today = date("2026-11-20")?;
        let spent = spend(1_050.0, 1_400.0);
        let decision = decide(&DecideInput {
            amount: 1000.0,
            thresholds: &[80.0, 100.0],
            alert_on_projection: true,
            alert_on_anomaly: true,
            anomaly_days: &[],
            spend: &spent,
            state: None,
            today,
            window_key: "2026-11",
        });
        assert_eq!(decision.raise, vec![AlertKind::Threshold(100.0)]);
        assert_eq!(decision.state.thresholds, vec![80.0, 100.0]);
        // Spent is already over: on course to be passed says nothing new.
        assert!(!decision.state.projection);

        let again = decide(&DecideInput {
            amount: 1000.0,
            thresholds: &[80.0, 100.0],
            alert_on_projection: true,
            alert_on_anomaly: true,
            anomaly_days: &[],
            spend: &spent,
            state: Some(&decision.state),
            today,
            window_key: "2026-11",
        });
        assert!(again.raise.is_empty());
        Ok(())
    }

    #[test]
    fn a_new_window_resolves_the_last_ones_alerts_and_keeps_recent_unusual_days() -> TestResult {
        let today = date("2026-12-02")?;
        let old = AlertState {
            month: "2026-11".to_string(),
            thresholds: vec![80.0],
            projection: true,
            anomalies: vec![
                "scope|2026-11-30".to_string(),
                "scope|2026-11-01".to_string(),
            ],
            alert_ids: vec![Uuid::nil().to_string()],
        };
        let spent = spend(10.0, 500.0);
        let decision = decide(&DecideInput {
            amount: 1000.0,
            thresholds: &[80.0, 100.0],
            alert_on_projection: true,
            alert_on_anomaly: true,
            anomaly_days: &[],
            spend: &spent,
            state: Some(&old),
            today,
            window_key: "2026-12",
        });
        assert_eq!(decision.resolve_alert_ids, vec![Uuid::nil().to_string()]);
        assert_eq!(decision.state.month, "2026-12");
        assert!(decision.state.thresholds.is_empty());
        assert_eq!(
            decision.state.anomalies,
            vec!["scope|2026-11-30".to_string()]
        );
        Ok(())
    }

    #[test]
    fn nothing_is_raised_where_no_costs_were_counted() -> TestResult {
        let none = Spend {
            spent: 5_000.0,
            projected: 9_000.0,
            ..Spend::default()
        };
        let decision = decide(&DecideInput {
            amount: 1000.0,
            thresholds: &[80.0, 100.0],
            alert_on_projection: true,
            alert_on_anomaly: true,
            anomaly_days: &[],
            spend: &none,
            state: None,
            today: date("2026-11-20")?,
            window_key: "2026-11",
        });
        assert!(decision.raise.is_empty());
        assert_eq!(decision.state.month, "2026-11");
        Ok(())
    }

    #[test]
    fn on_course_to_be_passed_is_told_once_a_window() -> TestResult {
        let spent = spend(500.0, 1_200.0);
        let decision = decide(&DecideInput {
            amount: 1000.0,
            thresholds: &[80.0, 100.0],
            alert_on_projection: true,
            alert_on_anomaly: true,
            anomaly_days: &[],
            spend: &spent,
            state: None,
            today: date("2026-11-20")?,
            window_key: "2026-11",
        });
        assert_eq!(decision.raise, vec![AlertKind::Projection]);
        assert!(decision.state.projection);
        Ok(())
    }

    #[test]
    fn alerts_read_as_node_writes_them() -> TestResult {
        let today = date("2026-11-20")?;
        let spent = spend(812.5, 1240.0);
        let threshold = describe(&DescribeInput {
            budget_name: "Production",
            scope: "every cloud account of the project",
            amount: 1000.0,
            currency: "USD",
            spend: &spent,
            alert: &AlertKind::Threshold(80.0),
            basis: None,
            today,
            window: None,
        });
        assert_eq!(threshold.title, "Cloud budget \"Production\" passed 80%");
        assert_eq!(
            threshold.description,
            "This month's cloud spend for every cloud account of the project is $812.50 of the $1,000.00 budget (81%), with 10 days of the month to go. At the pace of the last full week, the month is on course for $1,240.00."
        );
        assert_eq!(threshold.root_cause, None);

        let over = spend(600.0, 1100.0);
        let projection = describe(&DescribeInput {
            budget_name: "Production",
            scope: "the web account (AWS 123456789012)",
            amount: 1000.0,
            currency: "EUR",
            spend: &over,
            alert: &AlertKind::Projection,
            basis: Some(CostBasis::Net),
            today: date("2026-11-29")?,
            window: None,
        });
        assert_eq!(
            projection.title,
            "Cloud budget \"Production\" is on course to be passed"
        );
        assert!(projection.description.contains("on course for €1,100.00"));
        assert!(projection.description.contains("with 1 day to go"));
        assert!(projection.description.starts_with(
            "At the pace of the last full week, this month's net cloud spend for the web account"
        ));
        Ok(())
    }

    #[test]
    fn a_quarter_and_a_plan_month_say_what_they_are() -> TestResult {
        let today = date("2026-11-20")?;
        let quarter = DescribedWindow {
            noun: "quarter",
            is_plan_month: false,
            last_day: date("2026-12-31")?,
            has_later_months: true,
            year_amount: None,
            unusual_day_rule: None,
            whole_name: Some("the budget's costs as a whole"),
        };
        let spent = spend(2_500.0, 3_200.0);
        let words = describe(&DescribeInput {
            budget_name: "Ops",
            scope: "the costs its filter counts",
            amount: 3000.0,
            currency: "USD",
            spend: &spent,
            alert: &AlertKind::Threshold(80.0),
            basis: Some(CostBasis::Amortized),
            today,
            window: Some(&quarter),
        });
        assert_eq!(
            words.description,
            "This quarter's amortized cloud spend for the costs its filter counts is $2,500.00 of the $3,000.00 budget (83%), with 41 days of the quarter to go. With the rest of this month at the pace of the last full week and the months after it as forecast, the quarter is on course for $3,200.00."
        );

        let plan = DescribedWindow {
            noun: "month",
            is_plan_month: true,
            last_day: date("2026-11-30")?,
            has_later_months: false,
            year_amount: Some(12_000.0),
            unusual_day_rule: None,
            whole_name: Some("the budget's costs as a whole"),
        };
        let month = spend(900.0, 1_200.0);
        let words = describe(&DescribeInput {
            budget_name: "Ops",
            scope: "the costs its filter counts",
            amount: 1000.0,
            currency: "USD",
            spend: &month,
            alert: &AlertKind::Projection,
            basis: None,
            today,
            window: Some(&plan),
        });
        assert_eq!(
            words.description,
            "At the pace of the last full week, November's cloud spend for the costs its filter counts is on course for $1,200.00, over its $1,000.00 share of the $12,000.00 yearly budget. $900.00 (90%) is spent so far, with 10 days to go."
        );
        Ok(())
    }

    #[test]
    fn an_unusual_day_names_what_ran_high() -> TestResult {
        let day = AnomalyDay {
            account_row_id: SCOPE_ANOMALY_ROW.to_string(),
            account_scope: "the costs its filter counts".to_string(),
            day: "2026-11-19".to_string(),
            anomalies: vec![
                CostAnomaly {
                    day: "2026-11-19".to_string(),
                    service: String::new(),
                    amount: 300.0,
                    usual: 100.0,
                },
                CostAnomaly {
                    day: "2026-11-19".to_string(),
                    service: "AWS Lambda".to_string(),
                    amount: 80.0,
                    usual: 0.0,
                },
            ],
        };
        let window = DescribedWindow {
            noun: "month",
            is_plan_month: false,
            last_day: date("2026-11-30")?,
            has_later_months: false,
            year_amount: None,
            unusual_day_rule: None,
            whole_name: Some("the budget's costs as a whole"),
        };
        let spent = spend(500.0, 900.0);
        let words = describe(&DescribeInput {
            budget_name: "Ops",
            scope: "the costs its filter counts",
            amount: 1000.0,
            currency: "USD",
            spend: &spent,
            alert: &AlertKind::Anomaly(day.clone()),
            basis: None,
            today: date("2026-11-20")?,
            window: Some(&window),
        });
        assert_eq!(
            words.title,
            "Cloud budget \"Ops\": the costs its filter counts cost far more than usual on Nov 19"
        );
        assert_eq!(
            words.description,
            "On November 19, 2026, in the costs its filter counts, the budget's costs as a whole cost $300.00, 3.0 times its usual $100.00; and AWS Lambda cost $80.00, where it usually costs nothing. A day's usual is the median of the 14 days before it: a service is unusual at 2 times its usual day, the budget's costs as a whole at 1.5 times. This month's spend is $500.00 of the $1,000.00 budget (50%), on course for $900.00."
        );
        assert_eq!(
            fingerprint("b1", "2026-11", &AlertKind::Anomaly(day)),
            "cloud-budget:b1:2026-11:anomaly-scope-2026-11-19"
        );
        assert_eq!(
            fingerprint("b1", "2026-11", &AlertKind::Threshold(80.0)),
            "cloud-budget:b1:2026-11:threshold-80"
        );
        assert_eq!(
            fingerprint("b1", "2026-11", &AlertKind::Projection),
            "cloud-budget:b1:2026-11:projection"
        );
        Ok(())
    }

    #[test]
    fn the_root_cause_names_what_cost_the_most() {
        assert_eq!(
            describe_top_services(
                &[
                    ("Amazon EC2".to_string(), 437.87),
                    ("Amazon S3".to_string(), 272.74),
                    ("AWS Lambda".to_string(), 34.84)
                ],
                "USD",
                "month"
            )
            .as_deref(),
            Some("What cost the most this month: Amazon EC2 ($437.87), Amazon S3 ($272.74) and AWS Lambda ($34.84).")
        );
        assert_eq!(
            describe_top_services(&[("Virtual Machines".to_string(), 80.0)], "EUR", "month")
                .as_deref(),
            Some("What cost the most this month: Virtual Machines (€80.00).")
        );
        assert_eq!(describe_top_services(&[], "USD", "month"), None);
    }

    #[test]
    fn a_stored_state_reads_back() {
        let state = AlertState::read(Some(&json!({
            "month": "2026-11",
            "thresholds": [80, "100", "x"],
            "projection": "yes",
            "alertIds": [Uuid::nil().to_string(), "not-an-id", 3],
            "anomalies": ["acc|2026-11-19", "", 4],
        })));
        assert_eq!(
            state,
            Some(AlertState {
                month: "2026-11".to_string(),
                thresholds: vec![80.0, 100.0],
                projection: false,
                anomalies: vec!["acc|2026-11-19".to_string()],
                alert_ids: vec![Uuid::nil().to_string()],
            })
        );
        assert_eq!(AlertState::read(Some(&json!({"month": ""}))), None);
        assert_eq!(AlertState::read(None), None);
    }

    #[test]
    fn anomaly_titles_descriptions_and_unusual_day_rules_cover_all_branches(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mk_anom = |svc: &str, amount: f64, usual: f64| CostAnomaly {
            day: "2026-11-18".into(),
            service: svc.into(),
            amount,
            usual,
        };
        let empty_day = AnomalyDay {
            account_row_id: SCOPE_ANOMALY_ROW.into(),
            day: "2026-11-18".into(),
            account_scope: "All accounts".into(),
            anomalies: Vec::new(),
        };
        assert_eq!(anomaly_title_subject(&empty_day), "All accounts");
        let one_day = AnomalyDay {
            account_row_id: SCOPE_ANOMALY_ROW.into(),
            day: "2026-11-18".into(),
            account_scope: "All accounts".into(),
            anomalies: vec![mk_anom("AWS Lambda", 80.0, 5.0)],
        };
        assert_eq!(anomaly_title_subject(&one_day), "AWS Lambda");
        let two_day = AnomalyDay {
            anomalies: vec![
                mk_anom("AWS Lambda", 80.0, 5.0),
                mk_anom("Amazon S3", 40.0, 4.0),
            ],
            ..one_day.clone()
        };
        assert_eq!(
            anomaly_title_subject(&two_day),
            "AWS Lambda and 1 more service"
        );
        let three_day = AnomalyDay {
            anomalies: vec![
                mk_anom("AWS Lambda", 80.0, 5.0),
                mk_anom("Amazon S3", 40.0, 4.0),
                mk_anom("Amazon EC2", 90.0, 10.0),
            ],
            ..one_day
        };
        assert_eq!(
            anomaly_title_subject(&three_day),
            "AWS Lambda and 2 more services"
        );

        assert!(
            describe_anomaly(&mk_anom("", 25.0, 0.0), "USD", "Whole budget")
                .contains("Whole budget cost $25.00")
        );
        assert!(
            describe_anomaly(&mk_anom("AWS Lambda", 80.0, 5.0), "USD", "Whole")
                .contains("16.0 times its usual $5.00")
        );

        let last_day = NaiveDate::from_ymd_opt(2026, 11, 30).ok_or("date")?;
        let mk_win = |rule, whole_name| DescribedWindow {
            noun: "month",
            is_plan_month: false,
            last_day,
            has_later_months: false,
            year_amount: None,
            unusual_day_rule: rule,
            whole_name,
        };
        let pct_win = mk_win(
            Some(UnusualDayRule {
                unit: UnusualDayUnit::Percent,
                threshold: 50.0,
            }),
            None,
        );
        assert!(describe_unusual_day_rule(Some(&pct_win), "USD").contains("50%"));
        let amt_win = mk_win(
            Some(UnusualDayRule {
                unit: UnusualDayUnit::Amount,
                threshold: 25.0,
            }),
            None,
        );
        assert!(describe_unusual_day_rule(Some(&amt_win), "USD").contains("$25.00"));
        let whole_win = mk_win(None, Some("Prod"));
        assert!(describe_unusual_day_rule(Some(&whole_win), "USD").contains("as a whole"));
        assert!(!describe_unusual_day_rule(None, "USD").is_empty());
        Ok(())
    }
}
