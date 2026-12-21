//! What a budget's page and the Forecast page read (Node's `CloudBudgetReads`, #11008): a
//! budget's period month by month, this month's days, the full months before it and its
//! forecast (`POST /cloud-budget/:budgetId/spend`), and a scope's forecast with a what-if
//! (`POST /cloud-budget/forecast`).

use super::budget::{BudgetScope, CheckWindow};
use super::costs::{add_days, days_in_month, start_of_month, CostBasis, DailyTotals};
use super::forecast::{
    read_growth, Forecast, ForecastMonth, Growth, MonthKind, MAX_MONTHS_AHEAD, MONTHS_AHEAD,
};
use super::rules::{read_rules, Rule};
use super::words::{from_day, round_cents, to_day, to_month};
use crate::DomainError;
use chrono::{Datelike, NaiveDate};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use uuid::Uuid;

/// `isCloudBudgetScope`: one of the four scopes, as the API names them.
pub fn parse_scope(text: &str) -> Option<BudgetScope> {
    match text {
        "allAccounts" => Some(BudgetScope::AllAccounts),
        "account" => Some(BudgetScope::Account),
        "costGroup" => Some(BudgetScope::CostGroup),
        "filter" => Some(BudgetScope::Filter),
        _ => None,
    }
}

/// How the API names a scope.
pub fn scope_text(scope: BudgetScope) -> &'static str {
    match scope {
        BudgetScope::AllAccounts => "allAccounts",
        BudgetScope::Account => "account",
        BudgetScope::CostGroup => "costGroup",
        BudgetScope::Filter => "filter",
    }
}

/// A forecast's request, read and checked (`CloudCostForecastRequest`).
#[derive(Debug, Clone, PartialEq)]
pub struct ForecastRequest {
    /// What is forecast.
    pub scope: BudgetScope,
    /// Its account, of an account forecast.
    pub cloud_account_id: Option<Uuid>,
    /// Its cost group, of a cost group's.
    pub cloud_cost_group_id: Option<Uuid>,
    /// Its rules, of a filter's.
    pub filter_rules: Option<Vec<Rule>>,
    /// The currency asked for.
    pub currency: Option<String>,
    /// The basis asked for.
    pub basis: Option<CostBasis>,
    /// How many months ahead.
    pub months_ahead: i64,
    /// A what-if.
    pub growth: Option<Growth>,
}

fn read_id(value: Option<&Value>, what: &str) -> Result<Uuid, DomainError> {
    value
        .and_then(Value::as_str)
        .and_then(|text| Uuid::parse_str(text.trim()).ok())
        .ok_or_else(|| DomainError::BadData(format!("Choose the {what} to forecast.")))
}

/// `readCloudCostForecastRequest`: a scope with what it needs, an optional three-letter
/// currency and basis, the months ahead (1 to 24, twelve unless asked), and an optional what-if.
pub fn read_forecast_request(body: &Map<String, Value>) -> Result<ForecastRequest, DomainError> {
    let scope = match body.get("scope") {
        None | Some(Value::Null) => Some(BudgetScope::AllAccounts),
        Some(Value::String(text)) => parse_scope(text),
        Some(_) => None,
    }
    .ok_or_else(|| {
        DomainError::BadData(
            "Choose what to forecast: allAccounts, account, costGroup or filter.".to_string(),
        )
    })?;
    let mut request = ForecastRequest {
        scope,
        cloud_account_id: None,
        cloud_cost_group_id: None,
        filter_rules: None,
        currency: None,
        basis: None,
        months_ahead: MONTHS_AHEAD,
        growth: None,
    };
    match scope {
        BudgetScope::Account => {
            request.cloud_account_id = Some(read_id(body.get("cloudAccountId"), "account")?);
        }
        BudgetScope::CostGroup => {
            request.cloud_cost_group_id =
                Some(read_id(body.get("cloudCostGroupId"), "cost group")?);
        }
        BudgetScope::Filter => {
            // Refused with what to fix when the rules do not read (`readCloudCostRules`).
            let rules = read_rules(body.get("filterRules")).map_err(DomainError::BadData)?;
            if !rules.iter().any(|rule| !rule.conditions.is_empty()) {
                return Err(DomainError::BadData(
                    "Add at least one condition: the services, Regions or tags to forecast."
                        .to_string(),
                ));
            }
            request.filter_rules = Some(rules);
        }
        BudgetScope::AllAccounts => {}
    }
    match body.get("currency") {
        None | Some(Value::Null) => {}
        Some(value) => {
            let currency = match value {
                Value::String(text) => text.trim().to_uppercase(),
                other => other.to_string().to_uppercase(),
            };
            if currency.len() != 3 || !currency.bytes().all(|b| b.is_ascii_uppercase()) {
                return Err(DomainError::BadData(
                    "The currency must be a three-letter code such as USD or EUR.".to_string(),
                ));
            }
            request.currency = Some(currency);
        }
    }
    match body.get("basis") {
        None | Some(Value::Null) => {}
        Some(value) => {
            request.basis = Some(CostBasis::read(value.as_str()).ok_or_else(|| {
                DomainError::BadData("The cost basis must be billed, amortized or net.".to_string())
            })?);
        }
    }
    match body.get("monthsAhead") {
        None | Some(Value::Null) => {}
        Some(value) => {
            let months = match value {
                Value::Number(number) => number.as_f64(),
                Value::String(text) => text.trim().parse::<f64>().ok(),
                _ => None,
            }
            .filter(|months| {
                months.fract() == 0.0 && *months >= 1.0 && *months <= MAX_MONTHS_AHEAD as f64
            });
            request.months_ahead = months.map(|months| months as i64).ok_or_else(|| {
                DomainError::BadData(format!(
                    "A forecast is for 1 to {MAX_MONTHS_AHEAD}\u{a0}months ahead."
                ))
            })?;
        }
    }
    match body.get("growth") {
        None | Some(Value::Null) => {}
        Some(value) => {
            request.growth = Some(read_growth(Some(value)).ok_or_else(|| {
                DomainError::BadData(
                    "A what-if is {\"percent\": a number from -100 to 1000 but 0, \"fromMonth\": \"2027-01\"}."
                        .to_string(),
                )
            })?);
        }
    }
    Ok(request)
}

/// `getCloudBudgetPlannedToDate`: a split year's plan up to the day reported; `None` when the
/// year is not split.
pub fn planned_to_date(
    window: &CheckWindow,
    today: NaiveDate,
    latest_day: Option<&str>,
) -> Option<f64> {
    let plan = window.plan.as_ref()?;
    let this_month = to_month(today);
    let days = f64::from(days_in_month(today));
    let mut planned = 0.0;
    for (index, month) in window.period.window.months.iter().enumerate() {
        let share = plan.get(index).copied().unwrap_or(0.0);
        if *month < this_month {
            planned += share;
        }
        if *month == this_month {
            let reported_through = latest_day
                .and_then(from_day)
                .filter(|latest| to_month(*latest) == this_month)
                .map_or(0, |latest| latest.day());
            planned += share * f64::from(reported_through) / days;
        }
    }
    Some(round_cents(planned))
}

/// One month of a budget's period, as its page lists it (`CloudBudgetPageMonth`).
fn page_month(
    month: &str,
    kind: MonthKind,
    planned: Option<f64>,
    amount: f64,
) -> Map<String, Value> {
    let mut entry = Map::new();
    entry.insert("month".to_string(), json!(month));
    entry.insert("kind".to_string(), json!(kind.as_str()));
    if let Some(planned) = planned {
        entry.insert("planned".to_string(), json!(planned));
    }
    entry.insert("amount".to_string(), json!(amount));
    entry
}

/// `toCloudBudgetPageMonths`: the months before this one as they cost, this one so far and at
/// the pace, and the ones after it as forecast - each beside its share of a split year.
pub fn page_months(
    window: &CheckWindow,
    today: NaiveDate,
    past_months: &BTreeMap<String, f64>,
    month_to_date: f64,
    projected_month: f64,
    forecast: Option<&Forecast>,
) -> Vec<Value> {
    let this_month = to_month(today);
    let ahead: BTreeMap<&str, &ForecastMonth> = forecast
        .map(|forecast| {
            forecast
                .months
                .iter()
                .filter(|month| month.kind == MonthKind::Forecast)
                .map(|month| (month.month.as_str(), month))
                .collect()
        })
        .unwrap_or_default();
    window
        .period
        .window
        .months
        .iter()
        .enumerate()
        .map(|(index, month)| {
            let planned = window
                .plan
                .as_ref()
                .and_then(|plan| plan.get(index).copied());
            if *month < this_month {
                let amount = round_cents(past_months.get(month).copied().unwrap_or(0.0));
                return Value::Object(page_month(month, MonthKind::Actual, planned, amount));
            }
            if *month == this_month {
                let mut entry = page_month(
                    month,
                    MonthKind::Current,
                    planned,
                    round_cents(projected_month),
                );
                entry.insert("spent".to_string(), json!(round_cents(month_to_date)));
                return Value::Object(entry);
            }
            let found = ahead.get(month.as_str());
            let mut entry = page_month(
                month,
                MonthKind::Forecast,
                planned,
                found.map_or(0.0, |month| month.amount),
            );
            if let Some(low) = found.and_then(|month| month.low) {
                entry.insert("low".to_string(), json!(low));
            }
            if let Some(high) = found.and_then(|month| month.high) {
                entry.insert("high".to_string(), json!(high));
            }
            Value::Object(entry)
        })
        .collect()
}

/// `toCloudBudgetPageDays`: this month's days through today, each with its cost.
pub fn page_days(daily_totals: &DailyTotals, today: NaiveDate) -> Vec<Value> {
    let mut days = Vec::new();
    let mut day = start_of_month(today);
    while day <= today {
        let key = to_day(day);
        let amount = round_cents(daily_totals.get(&key).copied().unwrap_or(0.0));
        days.push(json!({"day": key, "amount": amount}));
        day = add_days(day, 1);
    }
    days
}

#[cfg(test)]
mod tests {
    use super::super::budget::{BudgetPeriod, MonthsWindow, PeriodWindow};
    use super::super::forecast::Method;
    use super::*;
    use chrono::NaiveDate;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap_or_default()
    }

    #[test]
    fn scope_parsing_forecast_requests_plan_and_page_helpers_cover_all_branches() {
        for (text, scope) in [
            ("allAccounts", BudgetScope::AllAccounts),
            ("account", BudgetScope::Account),
            ("costGroup", BudgetScope::CostGroup),
            ("filter", BudgetScope::Filter),
        ] {
            assert_eq!(parse_scope(text), Some(scope));
            assert_eq!(scope_text(scope), text);
        }
        assert_eq!(parse_scope("other"), None);

        let req = read_forecast_request(
            json!({
                "currency": "eur",
                "basis": "amortized",
                "monthsAhead": 6,
                "growth": {"percent": 15, "fromMonth": "2027-01"}
            })
            .as_object()
            .unwrap_or(&Map::new()),
        );
        assert!(req.is_ok());
        if let Ok(req) = req {
            assert_eq!(req.scope, BudgetScope::AllAccounts);
            assert_eq!(req.currency.as_deref(), Some("EUR"));
            assert_eq!(req.basis, Some(CostBasis::Amortized));
            assert_eq!(req.months_ahead, 6);
            assert!(req.growth.is_some());
        }

        let aid = Uuid::new_v4();
        let gid = Uuid::new_v4();
        assert!(read_forecast_request(
            json!({"scope": "account", "cloudAccountId": aid.to_string()})
                .as_object()
                .unwrap_or(&Map::new()),
        )
        .is_ok());
        assert!(read_forecast_request(
            json!({"scope": "account"})
                .as_object()
                .unwrap_or(&Map::new()),
        )
        .is_err());
        assert!(read_forecast_request(
            json!({"scope": "costGroup", "cloudCostGroupId": gid.to_string()})
                .as_object()
                .unwrap_or(&Map::new()),
        )
        .is_ok());
        assert!(read_forecast_request(
            json!({"scope": "filter", "filterRules": [{"conditions": [{"field": "service", "operator": "is", "values": ["Amazon EC2"]}]}]})
                .as_object()
                .unwrap_or(&Map::new()),
        )
        .is_ok());
        assert!(read_forecast_request(
            json!({"scope": "filter", "filterRules": []})
                .as_object()
                .unwrap_or(&Map::new()),
        )
        .is_err());
        assert!(read_forecast_request(
            json!({"scope": "bogus"}).as_object().unwrap_or(&Map::new()),
        )
        .is_err());
        assert!(read_forecast_request(
            json!({"currency": "US"}).as_object().unwrap_or(&Map::new()),
        )
        .is_err());
        assert!(read_forecast_request(
            json!({"basis": "bogus"}).as_object().unwrap_or(&Map::new()),
        )
        .is_err());
        assert!(read_forecast_request(
            json!({"monthsAhead": 0}).as_object().unwrap_or(&Map::new()),
        )
        .is_err());
        assert!(read_forecast_request(
            json!({"growth": {"percent": 0, "fromMonth": "2027-01"}})
                .as_object()
                .unwrap_or(&Map::new()),
        )
        .is_err());

        let months_win = MonthsWindow {
            key: "2026-10/3".to_string(),
            start: d(2026, 10, 1),
            last_day: d(2026, 12, 31),
            months: vec![
                "2026-10".to_string(),
                "2026-11".to_string(),
                "2026-12".to_string(),
            ],
        };
        let window = CheckWindow {
            window: months_win.clone(),
            period: PeriodWindow {
                period: BudgetPeriod::Quarter,
                window: months_win,
            },
            amount: 3000.0,
            plan: Some(vec![1000.0, 1000.0, 1000.0]),
            is_plan_month: false,
        };
        let today = d(2026, 11, 15);
        assert_eq!(
            planned_to_date(&window, today, Some("2026-11-15")),
            Some(1500.0)
        );
        let mut past = BTreeMap::new();
        past.insert("2026-10".to_string(), 950.5);
        let forecast = Forecast {
            method: Method::Trend,
            months_of_history: 3,
            history_from: Some("2026-08".to_string()),
            history_to: Some("2026-10".to_string()),
            trend_per_month: Some(50.0),
            seasonal_factors: None,
            confidence_percent: 80,
            daily_pace: 35.0,
            growth: None,
            months: vec![ForecastMonth {
                month: "2026-12".to_string(),
                kind: MonthKind::Forecast,
                amount: 1200.0,
                spent: None,
                low: Some(1050.0),
                high: Some(1350.0),
            }],
        };
        let months = page_months(&window, today, &past, 500.0, 1100.0, Some(&forecast));
        assert_eq!(months.len(), 3);
        assert_eq!(months[0]["kind"], "actual");
        assert_eq!(months[1]["kind"], "current");
        assert_eq!(months[1]["spent"], 500.0);
        assert_eq!(months[2]["kind"], "forecast");
        assert_eq!(months[2]["low"], 1050.0);

        let mut totals = DailyTotals::new();
        totals.insert("2026-11-01".to_string(), 33.333);
        let days = page_days(&totals, d(2026, 11, 3));
        assert_eq!(days.len(), 3);
        assert_eq!(days[0]["amount"], 33.33);
        assert_eq!(days[1]["amount"], 0.0);
    }
}
