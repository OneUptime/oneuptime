//! What a cloud budget's check decides and how its alerts read, as Node's
//! `CloudBudgetEvaluator` (`decide`, `describe`, `getFingerprint`) has it: which thresholds
//! were newly passed, whether the window is newly on course to be passed, which unusual days
//! are new, what the budget remembers of them (`alertState`), and the words of each alert.
//!
//! What a budget told is of its amount and the costs it counted then: one that was changed takes
//! back what is not so of it any more ([`take_back`]), and tells it anew once it is.

use super::budget::{is_window_over, UnusualDayRule, UnusualDayUnit};
use super::costs::{
    add_days, CostAnomaly, CostBasis, ANOMALY_ACCOUNT_RATIO, ANOMALY_BASELINE_DAYS,
    ANOMALY_SERVICE_RATIO,
};
use super::words::{
    format_alert_day, format_amount, month_name, plural, round_cents, to_day, to_fixed,
};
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
    /// What the thresholds and the projection were told of: the window's amount then, and the
    /// costs that counted. `None` where that was not kept.
    pub told_of: Option<Value>,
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
            told_of: record
                .get("toldOf")
                .filter(|told_of| !told_of.is_null())
                .cloned(),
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
            "toldOf": self.told_of,
            "thresholds": self.thresholds.iter().map(|t| js::number_value(*t)).collect::<Vec<_>>(),
            "projection": self.projection,
            "anomalies": self.anomalies,
            "alertIds": self.alert_ids,
        })
    }

    /// The state of the window called `window_key` as it starts: of what `previous` told, only the
    /// unusual days stay told, for as long as one is told of at all.
    pub(super) fn starting(window_key: &str, previous: Option<&Self>, today: NaiveDate) -> Self {
        let oldest = oldest_anomaly_day(today);
        let is_recent = |key: &&String| {
            let day = key.rsplit('|').next().unwrap_or_default();
            day >= oldest.as_str()
        };
        Self {
            month: window_key.to_string(),
            told_of: None,
            thresholds: Vec::new(),
            projection: false,
            anomalies: previous
                .map(|state| state.anomalies.iter().filter(is_recent).cloned().collect())
                .unwrap_or_default(),
            alert_ids: Vec::new(),
        }
    }

    /// The thresholds and the projection that it told, and `kept` did not.
    fn told_beyond(&self, kept: &Self) -> Vec<AlertKind> {
        let thresholds = self.thresholds.iter().copied();
        let thresholds = thresholds.filter(|threshold| !kept.thresholds.contains(threshold));
        let projection = (self.projection && !kept.projection).then_some(AlertKind::Projection);
        thresholds
            .map(AlertKind::Threshold)
            .chain(projection)
            .collect()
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

impl AlertKind {
    /// What tells the alert from the others of its budget's window.
    pub(super) fn key(&self) -> String {
        match self {
            Self::Threshold(threshold) => {
                format!("threshold-{}", js::to_string(&js::number_value(*threshold)))
            }
            Self::Projection => "projection".to_string(),
            Self::Anomaly(day) => format!("anomaly-{}-{}", day.account_row_id, day.day),
        }
    }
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

impl Spend {
    /// Whether it says what was spent. Where no cloud could be read, it says nothing: that is not
    /// a spend of nothing.
    fn is_known(&self) -> bool {
        self.accounts_counted > 0 || self.accounts_in_other_currencies > 0
    }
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
    /// The highest threshold that was told before.
    told_up_to: f64,
}

impl Decision {
    /// Takes `alert` back as told, as it was not raised: the next check decides on it again.
    pub(crate) fn not_raised(&mut self, alert: &AlertKind) {
        match alert {
            // Nor were the lower ones that were passed with it.
            AlertKind::Threshold(_) => {
                let told_up_to = self.told_up_to;
                self.state.thresholds.retain(|told| *told <= told_up_to);
            }
            AlertKind::Projection => self.state.projection = false,
            AlertKind::Anomaly(day) => {
                let key = day.key();
                self.state.anomalies.retain(|told| *told != key);
            }
        }
    }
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
    /// The costs its scope counts, as far as the budget and what it names decide them.
    pub costs: &'a Value,
    /// What its scope spent.
    pub spend: &'a Spend,
    /// What it remembered.
    pub state: Option<&'a AlertState>,
    /// Today.
    pub today: NaiveDate,
    /// The window's key.
    pub window_key: &'a str,
}

impl DecideInput<'_> {
    /// What a threshold is a share of: the window's amount, to the cent, and the costs that count.
    fn told_of(&self) -> Value {
        json!({ "amount": js::number_value(round_cents(self.amount)), "costs": self.costs })
    }

    /// Whether the window is on course to cost its amount.
    fn is_on_course(&self) -> bool {
        self.amount > 0.0 && self.spend.projected >= self.amount
    }
}

/// What a budget that was changed takes back of what it told.
#[derive(Debug, Clone, PartialEq)]
pub struct TakenBack {
    /// The key of the window it told that in.
    pub window_key: String,
    /// What is not so any more. Its alerts are over.
    pub alerts: Vec<AlertKind>,
    /// The other alerts that are over.
    pub alert_ids: Vec<String>,
    /// What the budget remembers from now on.
    pub state: AlertState,
}

/// What the budget takes back of what it told, as it was changed since: the thresholds that are
/// not passed of its new amount or costs, the projection that is not so of them or is not to be
/// told any more, and everything where it is checked over another window. `None` where all of it
/// still is so. A budget that was not changed takes nothing back: a correction of its costs, which
/// can take them back below a threshold for a day, is no reason to tell of it twice.
pub fn take_back(input: &DecideInput<'_>) -> Option<TakenBack> {
    let told = input.state?;
    if told.month != input.window_key {
        // What was told in a window that is over was so: [`decide`] starts anew.
        if is_window_over(&told.month, input.today) {
            return None;
        }
        let state = AlertState::starting(input.window_key, Some(told), input.today);
        return Some(TakenBack {
            window_key: told.month.clone(),
            alerts: told.told_beyond(&state),
            alert_ids: told.alert_ids.clone(),
            state,
        });
    }
    let mut state = told.clone();
    let told_of = Some(input.told_of());
    if input.spend.is_known() && told.told_of != told_of {
        state.thresholds = passed_thresholds(input.spend.spent, input.amount, &told.thresholds);
        state.projection &= input.is_on_course();
        state.told_of = told_of;
    }
    state.projection &= input.alert_on_projection;
    let alerts = told.told_beyond(&state);
    (!alerts.is_empty()).then(|| TakenBack {
        window_key: told.month.clone(),
        alerts,
        alert_ids: Vec::new(),
        state,
    })
}

/// `CloudBudgetEvaluator.decide`: the alerts to raise and the state to keep. A new window
/// starts again, resolving the last one's alerts; with no costs counted nothing is raised. What
/// is not so of the budget any more is taken back before ([`take_back`]).
pub fn decide(input: &DecideInput<'_>) -> Decision {
    let is_new_window = input
        .state
        .is_none_or(|state| state.month != input.window_key);
    let resolve_alert_ids = match input.state {
        Some(state) if is_new_window => state.alert_ids.clone(),
        _ => Vec::new(),
    };
    let mut state = match input.state {
        Some(state) if !is_new_window => state.clone(),
        previous => AlertState::starting(input.window_key, previous, input.today),
    };
    let mut raise = Vec::new();
    let told_up_to = state.thresholds.iter().copied().fold(0.0, f64::max);
    if input.spend.accounts_counted == 0 {
        return Decision {
            raise,
            state,
            resolve_alert_ids,
            told_up_to,
        };
    }
    state.told_of = Some(input.told_of());
    let passed = passed_thresholds(input.spend.spent, input.amount, input.thresholds);
    // A threshold added below one that was told says nothing new.
    if let Some(highest) = passed.last().filter(|highest| **highest > told_up_to) {
        raise.push(AlertKind::Threshold(*highest));
    }
    for threshold in passed {
        if !state.thresholds.contains(&threshold) {
            state.thresholds.push(threshold);
        }
    }
    state.thresholds.sort_by(f64::total_cmp);
    if input.alert_on_projection
        && !state.projection
        && input.is_on_course()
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
        told_up_to,
    }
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
    use crate::cloud_budgets::budget::{check_window, BudgetPeriod, PlanSplit};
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

    /// A budget of $1,000 for November that tells at 80 and 100 percent, checked on `today`.
    fn input<'a>(
        spend: &'a Spend,
        state: Option<&'a AlertState>,
        today: NaiveDate,
    ) -> DecideInput<'a> {
        DecideInput {
            amount: 1000.0,
            thresholds: &[80.0, 100.0],
            alert_on_projection: true,
            alert_on_anomaly: true,
            anomaly_days: &[],
            costs: &Value::Null,
            spend,
            state,
            today,
            window_key: "2026-11",
        }
    }

    #[test]
    fn the_highest_newly_passed_threshold_raises_one_alert() -> TestResult {
        let today = date("2026-11-20")?;
        let spent = spend(1_050.0, 1_400.0);
        let decision = decide(&input(&spent, None, today));
        assert_eq!(decision.raise, vec![AlertKind::Threshold(100.0)]);
        assert_eq!(decision.state.thresholds, vec![80.0, 100.0]);
        // Spent is already over: on course to be passed says nothing new.
        assert!(!decision.state.projection);

        let again = decide(&input(&spent, Some(&decision.state), today));
        assert!(again.raise.is_empty());
        Ok(())
    }

    #[test]
    fn a_new_window_resolves_the_last_ones_alerts_and_keeps_recent_unusual_days() -> TestResult {
        let today = date("2026-12-02")?;
        let old = AlertState {
            month: "2026-11".to_string(),
            told_of: None,
            thresholds: vec![80.0],
            projection: true,
            anomalies: vec![
                "scope|2026-11-30".to_string(),
                "scope|2026-11-01".to_string(),
            ],
            alert_ids: vec![Uuid::nil().to_string()],
        };
        let spent = spend(10.0, 500.0);
        let december = DecideInput {
            window_key: "2026-12",
            ..input(&spent, Some(&old), today)
        };
        // November is over, so what it told was so.
        assert_eq!(take_back(&december), None);
        let decision = decide(&december);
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
        let decision = decide(&input(&none, None, date("2026-11-20")?));
        assert!(decision.raise.is_empty());
        assert_eq!(decision.state.month, "2026-11");
        Ok(())
    }

    #[test]
    fn on_course_to_be_passed_is_told_once_a_window() -> TestResult {
        let today = date("2026-11-20")?;
        let spent = spend(500.0, 1_200.0);
        let decision = decide(&input(&spent, None, today));
        assert_eq!(decision.raise, vec![AlertKind::Projection]);
        assert!(decision.state.projection);
        let again = decide(&input(&spent, Some(&decision.state), today));
        assert!(again.raise.is_empty());
        Ok(())
    }

    #[test]
    fn what_was_not_raised_is_told_by_a_later_check() -> TestResult {
        let today = date("2026-11-20")?;
        let day = AnomalyDay {
            account_row_id: "scope".to_string(),
            account_scope: "the web account".to_string(),
            day: "2026-11-19".to_string(),
            anomalies: vec![CostAnomaly {
                day: "2026-11-19".to_string(),
                service: String::new(),
                amount: 90.0,
                usual: 9.0,
            }],
        };
        let days = [day.clone()];
        let (passed, on_course) = (spend(850.0, 850.0), spend(850.0, 1_400.0));
        let before = decide(&input(&passed, None, today)).state;
        for (spent, raised) in [
            (spend(1_050.0, 1_400.0), AlertKind::Threshold(100.0)),
            (on_course, AlertKind::Projection),
        ] {
            let check = DecideInput {
                anomaly_days: &days,
                ..input(&spent, Some(&before), today)
            };
            let anomaly = AlertKind::Anomaly(day.clone());
            let mut decision = decide(&check);
            assert_eq!(decision.raise, vec![raised.clone(), anomaly.clone()]);
            decision.not_raised(&raised);
            decision.not_raised(&anomaly);
            // Only what was told before counts as told.
            assert_eq!(decision.state, before);
            let again = decide(&DecideInput {
                state: Some(&decision.state),
                ..check
            });
            assert_eq!(again.raise, vec![raised, anomaly]);
        }
        Ok(())
    }

    #[test]
    fn a_budget_that_is_raised_tells_of_its_new_amount_in_the_same_period() -> TestResult {
        let today = date("2026-11-20")?;
        for (period, split) in [
            (BudgetPeriod::Month, PlanSplit::None),
            (BudgetPeriod::Quarter, PlanSplit::None),
            (BudgetPeriod::Year, PlanSplit::None),
            (BudgetPeriod::Year, PlanSplit::Equal),
        ] {
            let window_of = |amount| check_window(period, 1, amount, split, None, today);
            let (old, new) = (window_of(12_000.0), window_of(18_000.0));
            let key = new.window.key.as_str();
            let passed = spend(old.amount, old.amount);
            let told = decide(&DecideInput {
                amount: old.amount,
                window_key: key,
                ..input(&passed, None, today)
            });
            assert_eq!(told.raise, vec![AlertKind::Threshold(100.0)], "{key}");

            let taken_back = take_back(&DecideInput {
                amount: new.amount,
                window_key: key,
                ..input(&passed, Some(&told.state), today)
            })
            .ok_or_else(|| format!("{key}: two thirds of the new amount are spent"))?;
            assert_eq!(taken_back.window_key, key);
            assert_eq!(
                taken_back.alerts,
                vec![AlertKind::Threshold(80.0), AlertKind::Threshold(100.0)],
                "{key}"
            );
            let mut state = taken_back.state;
            for (share, raised) in [
                (0.7, vec![]),
                (0.85, vec![AlertKind::Threshold(80.0)]),
                (0.9, vec![]),
                (1.0, vec![AlertKind::Threshold(100.0)]),
                (1.1, vec![]),
            ] {
                let spent = spend(new.amount * share, new.amount * share);
                let check = DecideInput {
                    amount: new.amount,
                    window_key: key,
                    ..input(&spent, Some(&state), today)
                };
                assert_eq!(take_back(&check), None, "{key} at {share}");
                let decision = decide(&check);
                assert_eq!(decision.raise, raised, "{key} at {share}");
                state = decision.state;
            }
        }
        Ok(())
    }

    #[test]
    fn a_correction_of_the_costs_tells_nothing_twice() -> TestResult {
        let today = date("2026-11-20")?;
        let passed = spend(850.0, 850.0);
        let mut state = decide(&input(&passed, None, today)).state;
        for spent in [790.0, 850.0, 0.0, 850.0] {
            let spent = spend(spent, spent);
            let check = input(&spent, Some(&state), today);
            assert_eq!(take_back(&check), None);
            let decision = decide(&check);
            assert!(decision.raise.is_empty());
            assert_eq!(decision.state.thresholds, vec![80.0]);
            state = decision.state;
        }
        Ok(())
    }

    #[test]
    fn a_threshold_that_is_still_passed_after_a_change_stays_told() -> TestResult {
        let today = date("2026-11-20")?;
        let passed = spend(900.0, 900.0);
        let told = decide(&input(&passed, None, today)).state;
        let raised = DecideInput {
            amount: 1100.0,
            ..input(&passed, Some(&told), today)
        };
        assert_eq!(take_back(&raised), None);
        let decision = decide(&raised);
        assert!(decision.raise.is_empty());
        assert_eq!(decision.state.thresholds, vec![80.0]);

        // It is told of the new amount from here on, so a correction takes nothing back.
        let corrected = spend(870.0, 870.0);
        let check = DecideInput {
            amount: 1100.0,
            ..input(&corrected, Some(&decision.state), today)
        };
        assert_eq!(take_back(&check), None);
        Ok(())
    }

    #[test]
    fn other_thresholds_alone_tell_nothing_twice() -> TestResult {
        let today = date("2026-11-20")?;
        let passed = spend(860.0, 860.0);
        let mut state = decide(&input(&passed, None, today)).state;
        let changes: [(&[f64], Vec<AlertKind>); 4] = [
            (&[100.0], vec![]),
            (&[80.0, 100.0], vec![]),
            // Passed long before the one that was told.
            (&[50.0, 80.0, 100.0], vec![]),
            (&[50.0, 85.0, 100.0], vec![AlertKind::Threshold(85.0)]),
        ];
        for (thresholds, raised) in changes {
            let check = DecideInput {
                thresholds,
                ..input(&passed, Some(&state), today)
            };
            assert_eq!(take_back(&check), None, "{thresholds:?}");
            let decision = decide(&check);
            assert_eq!(decision.raise, raised, "{thresholds:?}");
            state = decision.state;
        }
        Ok(())
    }

    #[test]
    fn a_budget_of_other_costs_is_judged_by_them_once_they_are_known() -> TestResult {
        let today = date("2026-11-20")?;
        let (dollars, euros) = (json!({"currency": "USD"}), json!({"currency": "EUR"}));
        let passed = spend(1_050.0, 1_400.0);
        let told = decide(&DecideInput {
            costs: &dollars,
            ..input(&passed, None, today)
        })
        .state;
        let in_euros = |spend, state| DecideInput {
            costs: &euros,
            ..input(spend, Some(state), today)
        };
        // No cloud could be read: nobody knows whether it is passed.
        let unknown = Spend::default();
        assert_eq!(take_back(&in_euros(&unknown, &told)), None);
        let state = decide(&in_euros(&unknown, &told)).state;
        assert_eq!(state, told);
        // The clouds were read, and bill nothing in euros.
        let elsewhere = Spend {
            accounts_in_other_currencies: 2,
            ..Spend::default()
        };
        for spent in &[elsewhere, spend(300.0, 400.0)] {
            let taken_back = take_back(&in_euros(spent, &state)).ok_or("it is not passed")?;
            assert_eq!(
                taken_back.alerts,
                vec![AlertKind::Threshold(80.0), AlertKind::Threshold(100.0)]
            );
            assert!(taken_back.state.thresholds.is_empty());
        }
        Ok(())
    }

    #[test]
    fn being_on_course_is_taken_back_when_it_is_not_so_or_not_to_be_told() -> TestResult {
        let today = date("2026-11-20")?;
        let spent = spend(500.0, 1_200.0);
        let told = decide(&input(&spent, None, today)).state;
        let of = |amount, state| DecideInput {
            amount,
            ..input(&spent, Some(state), today)
        };
        // Still on course to pass the new amount.
        assert_eq!(take_back(&of(1_100.0, &told)), None);
        assert!(decide(&of(1_100.0, &told)).raise.is_empty());
        let taken_back = take_back(&of(1_500.0, &told)).ok_or("it is not on course")?;
        assert_eq!(taken_back.alerts, vec![AlertKind::Projection]);
        let later = spend(1_100.0, 1_600.0);
        let decision = decide(&DecideInput {
            amount: 1_500.0,
            ..input(&later, Some(&taken_back.state), today)
        });
        assert_eq!(decision.raise, vec![AlertKind::Projection]);

        let turned_off = DecideInput {
            alert_on_projection: false,
            ..of(1_000.0, &told)
        };
        let taken_back = take_back(&turned_off).ok_or("it is not to be told")?;
        assert_eq!(taken_back.alerts, vec![AlertKind::Projection]);
        assert_eq!(
            decide(&of(1_000.0, &taken_back.state)).raise,
            vec![AlertKind::Projection]
        );
        Ok(())
    }

    #[test]
    fn a_budget_of_another_period_takes_everything_back_and_starts_anew() -> TestResult {
        let today = date("2026-11-20")?;
        let told = AlertState {
            month: "2026-11".to_string(),
            told_of: None,
            thresholds: vec![80.0, 100.0],
            projection: true,
            anomalies: vec!["scope|2026-11-19".to_string()],
            alert_ids: vec![Uuid::nil().to_string()],
        };
        let spent = spend(2_500.0, 3_100.0);
        let of_quarter = |state| DecideInput {
            amount: 3_000.0,
            window_key: "2026-10/3",
            ..input(&spent, Some(state), today)
        };
        let taken_back = take_back(&of_quarter(&told)).ok_or("November is not over")?;
        assert_eq!(taken_back.window_key, "2026-11");
        assert_eq!(
            taken_back.alerts,
            vec![
                AlertKind::Threshold(80.0),
                AlertKind::Threshold(100.0),
                AlertKind::Projection
            ]
        );
        assert_eq!(taken_back.alert_ids, told.alert_ids);
        assert_eq!(taken_back.state.anomalies, told.anomalies);
        let decision = decide(&of_quarter(&taken_back.state));
        assert_eq!(
            decision.raise,
            vec![AlertKind::Threshold(80.0), AlertKind::Projection]
        );
        assert!(decision.resolve_alert_ids.is_empty());
        Ok(())
    }

    #[test]
    fn a_state_that_does_not_say_what_it_told_of_is_judged_once() -> TestResult {
        let today = date("2026-11-20")?;
        let kept = AlertState::read(Some(&json!({
            "month": "2026-11", "thresholds": [80, 100], "projection": false,
        })));
        let kept = kept.ok_or("a state")?;
        let passed = spend(1_050.0, 1_050.0);
        assert_eq!(take_back(&input(&passed, Some(&kept), today)), None);
        let raised_since = spend(670.0, 900.0);
        let taken_back = take_back(&input(&raised_since, Some(&kept), today));
        let taken_back = taken_back.ok_or("two thirds are spent")?;
        assert_eq!(
            taken_back.alerts,
            vec![AlertKind::Threshold(80.0), AlertKind::Threshold(100.0)]
        );
        let decision = decide(&input(&passed, Some(&taken_back.state), today));
        assert_eq!(decision.raise, vec![AlertKind::Threshold(100.0)]);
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
            alert: &AlertKind::Anomaly(day),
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
            "toldOf": {"amount": 83.33, "costs": {"currency": "USD"}},
            "thresholds": [80, "100", "x"],
            "projection": "yes",
            "alertIds": [Uuid::nil().to_string(), "not-an-id", 3],
            "anomalies": ["acc|2026-11-19", "", 4],
        })));
        let expected = AlertState {
            month: "2026-11".to_string(),
            told_of: Some(json!({"amount": 83.33, "costs": {"currency": "USD"}})),
            thresholds: vec![80.0, 100.0],
            projection: false,
            anomalies: vec!["acc|2026-11-19".to_string()],
            alert_ids: vec![Uuid::nil().to_string()],
        };
        assert_eq!(state.as_ref(), Some(&expected));
        for state in [
            AlertState {
                told_of: None,
                ..expected.clone()
            },
            expected,
        ] {
            assert_eq!(AlertState::read(Some(&state.to_json())), Some(state));
        }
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
