//! A stored budget on a day: the months it is checked over, what they may cost, and what the
//! costs it counts came to in them. A budget's own page and the cost reports that name it read
//! it here, so both say the same of the same day.

use super::budget::{
    check_window, project_window, read_fiscal_year_start_month, BudgetPeriod, BudgetScope,
    CheckWindow, PlanSplit,
};
use super::costs::{add_days, start_of_month, CostBasis, DailyTotals};
use super::evaluator::days_window;
use super::rules::{read_rules, Facts};
use super::spend_reader::ScopeRead;
use chrono::NaiveDate;
use ou_analytics_api::cloud_cost::allocation::AllocationReader;
use ou_analytics_api::AnalyticsApiError;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use uuid::Uuid;

/// The columns a budget's spend is worked out from (`CLOUD_BUDGET_SPEND_SELECT`): its scope,
/// amount, period and basis, and nothing else.
pub(crate) const SPEND_SELECT: [&str; 13] = [
    "_id",
    "projectId",
    "scope",
    "cloudAccountId",
    "cloudCostGroupId",
    "filterRules",
    "monthlyAmount",
    "currency",
    "costBasis",
    "period",
    "fiscalYearStartMonth",
    "planSplit",
    "monthlyPlan",
];

/// A budget on a day.
#[derive(Debug, Clone)]
pub(crate) struct StoredBudget {
    /// What its whole period may cost.
    pub(crate) amount: f64,
    /// The months it is checked over, and what they may cost.
    pub(crate) window: CheckWindow,
    /// How the costs it counts are read.
    pub(crate) read: ScopeRead,
}

impl StoredBudget {
    /// The basis the budget of `row` counts costs on, when it has one of its own.
    pub(crate) fn own_basis(row: &Map<String, Value>) -> Option<CostBasis> {
        CostBasis::read(text(row, "costBasis"))
    }

    /// The budget of `row` on `day`, the costs it counts on `basis`.
    pub(crate) fn of_row(row: &Map<String, Value>, basis: CostBasis, day: NaiveDate) -> Self {
        let cloud_account_id = id_of(row, "cloudAccountId");
        let scope = BudgetScope::read(text(row, "scope"), cloud_account_id.is_some());
        let amount = number(row, "monthlyAmount");
        // Node reads rules it cannot read as none (`readFilterRules`).
        let rules = if scope == BudgetScope::Filter {
            read_rules(row.get("filterRules")).unwrap_or_default()
        } else {
            Vec::new()
        };
        Self {
            amount,
            window: check_window(
                BudgetPeriod::read(text(row, "period")),
                read_fiscal_year_start_month(
                    row.get("fiscalYearStartMonth").and_then(Value::as_i64),
                ),
                amount,
                PlanSplit::read(text(row, "planSplit")),
                row.get("monthlyPlan"),
                day,
            ),
            read: ScopeRead {
                scope,
                cloud_account_id,
                cloud_cost_group_id: id_of(row, "cloudCostGroupId"),
                rules,
                facts: Facts::default(),
                currency: text(row, "currency").unwrap_or("USD").to_uppercase(),
                basis,
                today: day,
            },
        }
    }
}

fn text<'a>(row: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    row.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

fn id_of(row: &Map<String, Value>, key: &str) -> Option<Uuid> {
    match row.get(key) {
        Some(Value::String(text)) => Uuid::parse_str(text.trim()).ok(),
        Some(Value::Object(object)) => object
            .get("_id")
            .or_else(|| object.get("value"))
            .and_then(Value::as_str)
            .and_then(|text| Uuid::parse_str(text.trim()).ok()),
        _ => None,
    }
}

fn number(row: &Map<String, Value>, key: &str) -> f64 {
    let value = row.get(key).map_or(f64::NAN, ou_model_hooks::js::to_number);
    if value.is_finite() {
        value
    } else {
        0.0
    }
}

/// What the months each of `budgets` is checked over cost up to its day, as its own page says
/// on that day. Budgets that count the same costs are read together; a filter's needs its
/// facts first ([`ScopeRead::with_facts`]).
pub(crate) async fn spent_of(
    reader: &AllocationReader<'_>,
    budgets: &[StoredBudget],
) -> Result<Vec<f64>, AnalyticsApiError> {
    let mut read: Vec<(&ScopeRead, DailyTotals, BTreeMap<String, f64>)> = Vec::new();
    let mut spent = Vec::with_capacity(budgets.len());
    for budget in budgets {
        let costs = &budget.read;
        let index = match read.iter().position(|(known, _, _)| *known == costs) {
            Some(index) => index,
            None => {
                let first_month = budgets
                    .iter()
                    .filter(|other| other.read == *costs)
                    .fold(budget.window.window.start, |first, other| {
                        first.min(other.window.window.start)
                    });
                let last_month_end = add_days(start_of_month(costs.today), -1);
                let (first_day, last_day) = days_window(costs.today);
                let (days, months) =
                    tokio::try_join!(costs.read_days(reader, first_day, last_day), async {
                        if first_month > last_month_end {
                            return Ok(BTreeMap::new());
                        }
                        costs.read_months(reader, first_month, last_month_end).await
                    })?;
                read.push((costs, days, months));
                read.len() - 1
            }
        };
        let (_, days, months) = &read[index];
        let window = &budget.window.window;
        spent.push(project_window(window, costs.today, months, days, None).spent);
    }
    Ok(spent)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_column_is_read_in_every_form_it_comes_in() {
        let id = Uuid::from_u128(7);
        let row = Map::from_iter([
            ("text".to_string(), json!(id.to_string())),
            ("record".to_string(), json!({ "_id": id.to_string() })),
            ("wrapped".to_string(), json!({ "value": id.to_string() })),
            ("number".to_string(), json!(12.5)),
            ("word".to_string(), json!("bad")),
            ("padded".to_string(), json!("  USD  ")),
            ("blank".to_string(), json!("   ")),
        ]);
        for column in ["text", "record", "wrapped"] {
            assert_eq!(id_of(&row, column), Some(id), "{column}");
        }
        for column in ["number", "word", "missing"] {
            assert_eq!(id_of(&row, column), None, "{column}");
        }
        assert_eq!((number(&row, "number"), number(&row, "word")), (12.5, 0.0));
        assert_eq!(text(&row, "padded"), Some("USD"));
        assert_eq!(text(&row, "blank"), None);
    }
}
