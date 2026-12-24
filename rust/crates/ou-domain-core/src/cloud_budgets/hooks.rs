//! A cloud budget as it is written (Node's `CloudBudgetService`, #11008):
//!
//! - an amount above zero, a currency code, the thresholds as whole percents;
//! - a scope with what it needs - an account, a cost group, a filter that reads as a cost
//!   group's rules - and nothing another scope needs, so a budget never names an account it does
//!   not count. A write that names no scope but gives one of the three has the budget count that;
//! - a period, a fiscal year's first month from 1 to 12, and a plan only for a yearly budget,
//!   with twelve monthly amounts for one typed by month, whose total becomes the amount;
//! - its own unusual day: a threshold above zero, an amount or a percent.
//!
//! What an update leaves out stays as it is saved, and is checked with what it sends.
//!
//! Every record its filter names being the project's is `ou_db_pg`'s project references' check.
//!
//! Once saved, it is compared with what its scope costs, so its page says how far it is at
//! once: the hook queues `Cloud:EvaluateCloudBudgets` for it (Node's `evaluateSoon`), which the
//! worker checks without making the write wait. The same run resolves the alerts of a budget that
//! was turned off or deleted.

use super::budget::{read_monthly_plan, BudgetScope, UNUSUAL_DAY_MAX_PERCENT};
use super::evaluator::EVALUATE_BUDGETS_JOB;
use super::page::{parse_scope, scope_text};
use super::rules::{read_rules, rules_json};
use crate::live_clients::WORKER_QUEUE_NAME;
use async_trait::async_trait;
use ou_db_pg::relation_id::{is_present, read_consistent, stamp};
use ou_db_pg::{
    CreateBy, DbError, HookContext, ModelHooks, OnCreate, OnDelete, OnUpdate, PgRow, UpdateBy,
};
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_model_hooks::budgets::{normalize_amount, normalize_thresholds};
use ou_model_hooks::js;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// `CLOUD_BUDGET_AMOUNT_ERROR`.
pub const AMOUNT_ERROR: &str = "The amount must be a number greater than 0.";
/// `CLOUD_BUDGET_CURRENCY_ERROR`.
const CURRENCY_ERROR: &str = "The currency must be a three-letter code such as USD or EUR.";
/// `CLOUD_BUDGET_SCOPE_ERROR`.
const SCOPE_ERROR: &str =
    "Choose what the budget counts: allAccounts, account, costGroup or filter.";
/// `CLOUD_BUDGET_ACCOUNT_ERROR`.
const ACCOUNT_ERROR: &str =
    "Choose the account this budget is for, or make it a budget for every account.";
/// `CLOUD_BUDGET_COST_GROUP_ERROR`.
const COST_GROUP_ERROR: &str = "Choose the cost group this budget is for. Cost groups are made under Cloud > Spend > Cost Groups.";
/// `CLOUD_BUDGET_FILTER_ERROR`.
pub const FILTER_ERROR: &str =
    "Add at least one condition to the filter: the services, Regions or tags this budget counts.";
/// `CLOUD_BUDGET_PERIOD_ERROR`.
const PERIOD_ERROR: &str = "Choose the budget's period: month, quarter or year.";
/// `CLOUD_BUDGET_FISCAL_YEAR_ERROR`.
const FISCAL_YEAR_ERROR: &str =
    "The fiscal year's first month must be a whole number from 1 (January) to 12 (December).";
/// `CLOUD_BUDGET_PLAN_SPLIT_ERROR`.
const PLAN_SPLIT_ERROR: &str = "Choose how the year is planned: none, equal or byMonth.";
/// `CLOUD_BUDGET_MONTHLY_PLAN_ERROR`.
pub const MONTHLY_PLAN_ERROR: &str = "A plan by month needs twelve amounts of zero or more, one for each month from the fiscal year's first, and at least one above zero.";
/// What an amount is refused with that is sent alone for a year that is planned by month.
const PLANNED_AMOUNT_ERROR: &str = "This budget is planned by month, and its amount is the total of its months. Send monthlyPlan to change it, or planSplit to plan the year in another way.";
/// `CLOUD_BUDGET_UNUSUAL_DAY_UNIT_ERROR`.
const UNUSUAL_DAY_UNIT_ERROR: &str = "Say what the unusual day's threshold is: amount or percent.";
/// An update of several budgets that would leave each with something else.
const DIFFERENT_BUDGETS_ERROR: &str =
    "This change would not come to the same for each of these budgets. Update them one at a time.";

/// `CLOUD_BUDGET_UNUSUAL_DAY_ERROR`.
fn unusual_day_error() -> String {
    format!(
        "An unusual day's threshold must be a number greater than 0: an amount, or a percent of the usual day up to {}.",
        UNUSUAL_DAY_MAX_PERCENT as i64
    )
}

/// A budget's account and cost group, by their ID columns and their relations.
const ACCOUNT_KEYS: [&str; 2] = ["cloudAccountId", "cloudAccount"];
const COST_GROUP_KEYS: [&str; 2] = ["cloudCostGroupId", "cloudCostGroup"];

/// A budget's own unusual day.
const THRESHOLD: &str = "unusualDayThreshold";
const THRESHOLD_UNIT: &str = "unusualDayThresholdUnit";

/// Columns of a budget that are checked together: which they are, and how a write leaves them -
/// what it sends over what is saved, of a new budget nothing.
type Part = (
    &'static [&'static str],
    fn(&PgRow, Option<&PgRow>) -> Result<PgRow, DbError>,
);
const PARTS: [Part; 2] = [
    (
        &[
            "scope",
            "cloudAccountId",
            "cloudCostGroupId",
            "filterRules",
            "period",
            "planSplit",
            "monthlyPlan",
            "monthlyAmount",
        ],
        shape,
    ),
    (&[THRESHOLD, THRESHOLD_UNIT], unusual_day),
];

fn bad(message: impl Into<String>) -> DbError {
    DbError::BadData(message.into())
}

/// `normalizeCurrency`.
fn normalize_currency(value: &Value) -> Result<Value, DbError> {
    let currency = value
        .as_str()
        .map(|text| text.trim().to_uppercase())
        .unwrap_or_default();
    if currency.len() != 3 || !currency.bytes().all(|b| b.is_ascii_uppercase()) {
        return Err(bad(CURRENCY_ERROR));
    }
    Ok(json!(currency))
}

/// A form's number - text or a number - as Node's `Number` reads it; `NaN` for anything else.
fn number_of(value: &Value) -> f64 {
    match value {
        Value::String(text) if js::trim(text).is_empty() => f64::NAN,
        Value::String(_) | Value::Number(_) => js::to_number(value),
        _ => f64::NAN,
    }
}

/// `normalizeFiscalYearStartMonth`.
fn normalize_fiscal_year_start_month(value: &Value) -> Result<Value, DbError> {
    let month = number_of(value);
    if month.fract() != 0.0 || !(1.0..=12.0).contains(&month) {
        return Err(bad(FISCAL_YEAR_ERROR));
    }
    Ok(json!(month as i64))
}

/// Whether a value says nothing: none, or blank text.
fn is_blank(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(text) => js::trim(text).is_empty(),
        _ => false,
    }
}

/// A column as a write leaves it: what it sends, else what is saved. `None` where that is none.
fn after<'a>(sent: &'a PgRow, saved: Option<&'a PgRow>, column: &str) -> Option<&'a Value> {
    sent.get(column)
        .or_else(|| saved.and_then(|budget| budget.get(column)))
        .filter(|value| !value.is_null())
}

fn columns<const N: usize>(values: [(&str, Value); N]) -> PgRow {
    values
        .into_iter()
        .map(|(column, value)| (column.to_string(), value))
        .collect()
}

/// A budget's own unusual day as a write leaves it: a threshold above zero in its unit - an
/// amount, or a percent at most ten times the usual day - or neither.
fn unusual_day(sent: &PgRow, saved: Option<&PgRow>) -> Result<PgRow, DbError> {
    let sends_threshold = sent.contains_key(THRESHOLD);
    let Some(threshold) = after(sent, saved, THRESHOLD).filter(|value| !is_blank(value)) else {
        // A threshold that is emptied takes its unit along. A unit alone has no threshold to be
        // for, except the one a new budget's form starts with.
        let is_for_nothing = !sends_threshold
            && sent.get(THRESHOLD_UNIT).is_some_and(|unit| {
                !is_blank(unit) && (saved.is_some() || unit.as_str() != Some("amount"))
            });
        if is_for_nothing {
            return Err(bad(unusual_day_error()));
        }
        return Ok(columns([
            (THRESHOLD, Value::Null),
            (THRESHOLD_UNIT, Value::Null),
        ]));
    };
    let unit = after(sent, saved, THRESHOLD_UNIT).filter(|value| !is_blank(value));
    let (unit, most) = match unit.map(Value::as_str) {
        // A threshold that names no unit is an amount. A saved one is not made one by a unit
        // that is emptied.
        None if sends_threshold || !sent.contains_key(THRESHOLD_UNIT) => ("amount", f64::MAX),
        Some(Some("amount")) => ("amount", f64::MAX),
        Some(Some("percent")) => ("percent", UNUSUAL_DAY_MAX_PERCENT),
        _ => return Err(bad(UNUSUAL_DAY_UNIT_ERROR)),
    };
    let threshold = number_of(threshold);
    if threshold > 0.0 && threshold <= most {
        Ok(columns([
            (THRESHOLD, js::number_value(threshold)),
            (THRESHOLD_UNIT, json!(unit)),
        ]))
    } else {
        Err(bad(unusual_day_error()))
    }
}

/// What a write has a budget count: the scope it names, else that of what it gives: a cost
/// group, a filter or an account, in this order. `None` where it says neither.
fn scope_sent(sent: &PgRow) -> Result<Option<BudgetScope>, DbError> {
    let given = |column: &str| sent.get(column).filter(|value| !is_blank(value));
    if let Some(scope) = given("scope") {
        let scope = scope.as_str().and_then(parse_scope);
        return scope.map(Some).ok_or_else(|| bad(SCOPE_ERROR));
    }
    Ok([
        ("cloudCostGroupId", BudgetScope::CostGroup),
        ("filterRules", BudgetScope::Filter),
        ("cloudAccountId", BudgetScope::Account),
    ]
    .into_iter()
    .find_map(|(column, scope)| {
        given(column)
            .filter(|value| **value != json!([]))
            .map(|_| scope)
    }))
}

/// One of a column's words, the first where the column is empty.
fn word(
    value: Option<&Value>,
    words: [&'static str; 3],
    error: &str,
) -> Result<&'static str, DbError> {
    let [first, ..] = words;
    match value {
        None => Ok(first),
        Some(value) => words
            .into_iter()
            .find(|word| value.as_str() == Some(*word))
            .ok_or_else(|| bad(error)),
    }
}

/// What a budget counts, its period, its plan and its amount as a write leaves them: what the
/// scope needs is there and what another scope needs is not, a filter reads, a month or a
/// quarter is not split, and a plan by month adds up to the amount.
fn shape(sent: &PgRow, saved: Option<&PgRow>) -> Result<PgRow, DbError> {
    let scope = scope_sent(sent)?.unwrap_or_else(|| {
        let saved = |column: &str| saved.and_then(|budget| budget.get(column)?.as_str());
        BudgetScope::read(saved("scope"), saved("cloudAccountId").is_some())
    });
    let after = |column: &str| after(sent, saved, column);
    let needed = |column: &str, error: &str| after(column).cloned().ok_or_else(|| bad(error));
    let (mut account, mut cost_group, mut filter) = (Value::Null, Value::Null, Value::Null);
    match scope {
        BudgetScope::AllAccounts => {}
        BudgetScope::Account => account = needed("cloudAccountId", ACCOUNT_ERROR)?,
        BudgetScope::CostGroup => cost_group = needed("cloudCostGroupId", COST_GROUP_ERROR)?,
        BudgetScope::Filter => {
            // Refused with what to fix when the rules do not read.
            let rules = read_rules(after("filterRules")).map_err(bad)?;
            if rules.is_empty() {
                return Err(bad(FILTER_ERROR));
            }
            // Kept as they were read: trimmed, without repeats.
            filter = rules_json(&rules);
        }
    }
    let period = word(after("period"), ["month", "quarter", "year"], PERIOD_ERROR)?;
    let split = word(
        after("planSplit"),
        ["none", "equal", "byMonth"],
        PLAN_SPLIT_ERROR,
    )?;
    // A month or a quarter is never split: its amount is the period's.
    let split = if period == "year" { split } else { "none" };
    // Kept while not used, so a switch back to it finds the months typed.
    let plan = read_monthly_plan(after("monthlyPlan"));
    let mut amount = after("monthlyAmount").cloned().unwrap_or_default();
    if split == "byMonth" {
        let total: f64 = plan.iter().flatten().sum();
        if total <= 0.0 {
            return Err(bad(MONTHLY_PLAN_ERROR));
        }
        let is_sent_alone =
            sent.contains_key("monthlyAmount") && !is_present(sent, &["planSplit", "monthlyPlan"]);
        if is_sent_alone && (number_of(&amount) - total).abs() >= 0.005 {
            return Err(bad(PLANNED_AMOUNT_ERROR));
        }
        amount = js::number_value(total);
    }
    Ok(columns([
        ("scope", json!(scope_text(scope))),
        ("cloudAccountId", account),
        ("cloudCostGroupId", cost_group),
        ("filterRules", filter),
        ("period", json!(period)),
        ("planSplit", json!(split)),
        ("monthlyPlan", plan.map_or(Value::Null, |plan| json!(plan))),
        ("monthlyAmount", amount),
    ]))
}

/// Writes a part of the `budgets` an update reaches as it leaves each of them: the columns it
/// sends, and those that change with them. One write says one value a column, so budgets it
/// would leave with different ones are refused.
fn write_part(data: &mut PgRow, budgets: &[PgRow], (_, read): Part) -> Result<(), DbError> {
    let mut written = Vec::with_capacity(budgets.len());
    for budget in budgets {
        // A budget that is no longer whole, as one whose cost group was deleted, is as it is.
        let before = read(&PgRow::new(), Some(budget)).unwrap_or_else(|_| budget.clone());
        written.push((before, read(data, Some(budget))?));
    }
    let Some((_, first)) = written.first() else {
        return Ok(());
    };
    for (column, value) in first {
        let stays = |(before, after): &(PgRow, PgRow)| before.get(column) == after.get(column);
        if !data.contains_key(column) && written.iter().all(stays) {
            continue;
        }
        if written
            .iter()
            .any(|(_, after)| after.get(column) != Some(value))
        {
            return Err(bad(DIFFERENT_BUDGETS_ERROR));
        }
        data.insert(column.clone(), value.clone());
    }
    Ok(())
}

/// Leaves a budget's account and its cost group in a write under their ID columns alone.
fn read_references(data: &mut PgRow) -> Result<(), DbError> {
    for (keys, title) in [
        (ACCOUNT_KEYS, "Cloud Account"),
        (COST_GROUP_KEYS, "Cloud Cost Group"),
    ] {
        if is_present(data, &keys) {
            let id = read_consistent(data, &keys, title)?;
            stamp(data, &keys, id.as_deref());
        }
    }
    Ok(())
}

/// The hooks of `CloudBudget`.
#[derive(Debug, Clone, Copy, Default)]
pub struct CloudBudgetHooks;

/// `evaluateSoon`: the budget compared with what its scope costs right after the write,
/// without making the write wait - queued for the worker's `Cloud:EvaluateCloudBudgets`, which
/// checks only it, or resolves its alerts when it is off or gone. A queue that cannot be written is
/// logged: the hourly check catches up.
pub async fn evaluate_soon(pool: &PgPool, budget_id: Uuid) {
    // One job a write: a change made while the budget's last check still runs is checked too.
    let job = EnqueueJob::new(
        WORKER_QUEUE_NAME,
        json!({
            "jobName": EVALUATE_BUDGETS_JOB,
            "data": { "cloudBudgetId": budget_id.to_string() },
        }),
    );
    if let Err(error) = PgJobQueue::new(pool.clone()).enqueue(&job).await {
        tracing::error!(
            "Cloud budget {budget_id} is not checked before the next hourly check: {error}"
        );
    }
}

/// A column a write sends: any value of a create, as Node reads one, and any but `null` of an
/// update, which leaves the rest of the budget alone.
fn sent(data: &PgRow, column: &str, is_create: bool) -> Option<Value> {
    data.get(column)
        .filter(|value| is_create || !value.is_null())
        .cloned()
}

/// The columns a write sends, each checked and tidied: an edit of the name leaves the rest.
fn normalize_sent(data: &mut PgRow, is_create: bool) -> Result<(), DbError> {
    if let Some(currency) = sent(data, "currency", is_create) {
        data.insert("currency".to_string(), normalize_currency(&currency)?);
    }
    if let Some(thresholds) = sent(data, "alertThresholds", is_create) {
        data.insert(
            "alertThresholds".to_string(),
            normalize_thresholds(&thresholds),
        );
    }
    if let Some(month) = sent(data, "fiscalYearStartMonth", false) {
        data.insert(
            "fiscalYearStartMonth".to_string(),
            normalize_fiscal_year_start_month(&month)?,
        );
    }
    Ok(())
}

#[async_trait]
impl ModelHooks for CloudBudgetHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let data = &mut create_by.data;
        read_references(data)?;
        for (_, read) in PARTS {
            let written = read(data, None)?;
            data.extend(written);
        }
        let amount = normalize_amount(data.get("monthlyAmount"), AMOUNT_ERROR)?;
        data.insert("monthlyAmount".to_string(), amount);
        normalize_sent(data, true)?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let data = &mut update_by.data;
        if let Some(amount) = sent(data, "monthlyAmount", false) {
            data.insert(
                "monthlyAmount".to_string(),
                normalize_amount(Some(&amount), AMOUNT_ERROR)?,
            );
        }
        normalize_sent(data, false)?;
        read_references(data)?;
        let parts: Vec<Part> = PARTS
            .into_iter()
            .filter(|(columns, _)| is_present(data, columns))
            .collect();
        if parts.is_empty() {
            return Ok(OnUpdate::new(update_by));
        }
        let select = PARTS
            .iter()
            .flat_map(|(columns, _)| columns.iter())
            .map(|column| ((*column).to_string(), Value::Bool(true)))
            .collect();
        let budgets = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        for part in parts {
            write_part(&mut update_by.data, &budgets, part)?;
        }
        Ok(OnUpdate::new(update_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let id = created
            .get("_id")
            .and_then(Value::as_str)
            .and_then(|id| Uuid::parse_str(id).ok());
        if let (Some(id), Some(pool)) = (id, ctx.service.primary_pool()) {
            evaluate_soon(pool, id).await;
        }
        Ok(created)
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        _on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if let Some(pool) = ctx.service.primary_pool() {
            for id in updated_ids {
                evaluate_soon(pool, *id).await;
            }
        }
        Ok(())
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        _on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if let Some(pool) = ctx.service.primary_pool() {
            for id in deleted_ids {
                evaluate_soon(pool, *id).await;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_currency_and_a_fiscal_month_read_as_node_reads_them() {
        assert_eq!(normalize_currency(&json!(" eur ")), Ok(json!("EUR")));
        assert!(normalize_currency(&json!("euro")).is_err());
        assert!(normalize_currency(&json!(12)).is_err());
        assert_eq!(normalize_fiscal_year_start_month(&json!("4")), Ok(json!(4)));
        assert_eq!(normalize_fiscal_year_start_month(&json!(12)), Ok(json!(12)));
        for refused in [json!(0), json!(13), json!("4.5"), json!(""), json!(true)] {
            assert!(
                normalize_fiscal_year_start_month(&refused).is_err(),
                "{refused}"
            );
        }
    }

    /// A row of a write or of a saved budget.
    fn row(value: Value) -> PgRow {
        value.as_object().cloned().unwrap_or_default()
    }

    /// The unusual day a write leaves: a threshold and its unit.
    fn unusual(sent: Value, saved: Option<Value>) -> Result<Value, DbError> {
        let written = unusual_day(&row(sent), saved.map(row).as_ref())?;
        Ok(json!([written[THRESHOLD], written[THRESHOLD_UNIT]]))
    }

    fn refused(error: &str) -> DbError {
        DbError::BadData(error.to_string())
    }

    #[test]
    fn an_unusual_day_is_a_threshold_above_zero_in_its_unit_or_none() {
        for (sent, written) in [
            (json!({}), json!([null, null])),
            (
                json!({ THRESHOLD: " ", THRESHOLD_UNIT: "percent" }),
                json!([null, null]),
            ),
            (json!({ THRESHOLD: "50" }), json!([50, "amount"])),
            (
                json!({ THRESHOLD: 50, THRESHOLD_UNIT: null }),
                json!([50, "amount"]),
            ),
            (
                json!({ THRESHOLD: 200, THRESHOLD_UNIT: "percent" }),
                json!([200, "percent"]),
            ),
            // The Dashboard's form of a new budget, with no threshold typed.
            (json!({ THRESHOLD_UNIT: "amount" }), json!([null, null])),
        ] {
            assert_eq!(unusual(sent.clone(), None), Ok(written), "{sent}");
        }
        let threshold = refused(&unusual_day_error());
        for (sent, error) in [
            (json!({ THRESHOLD: 0 }), &threshold),
            (json!({ THRESHOLD: [] }), &threshold),
            (
                json!({ THRESHOLD: 2000, THRESHOLD_UNIT: "percent" }),
                &threshold,
            ),
            (json!({ THRESHOLD_UNIT: "percent" }), &threshold),
            (
                json!({ THRESHOLD: 5, THRESHOLD_UNIT: "days" }),
                &refused(UNUSUAL_DAY_UNIT_ERROR),
            ),
        ] {
            assert_eq!(unusual(sent.clone(), None).as_ref(), Err(error), "{sent}");
        }
    }

    #[test]
    fn a_threshold_or_a_unit_sent_alone_goes_with_the_one_that_is_saved() {
        let percent = json!({ THRESHOLD: 40, THRESHOLD_UNIT: "percent" });
        let amount = json!({ THRESHOLD: "5000", THRESHOLD_UNIT: "amount" });
        let none = json!({ THRESHOLD: null, THRESHOLD_UNIT: null });
        for (sent, saved, written) in [
            (json!({ THRESHOLD: 50 }), &percent, json!([50, "percent"])),
            (json!({ THRESHOLD: 50 }), &amount, json!([50, "amount"])),
            (json!({ THRESHOLD: 50 }), &none, json!([50, "amount"])),
            (
                json!({ THRESHOLD_UNIT: "amount" }),
                &percent,
                json!([40, "amount"]),
            ),
            (json!({ THRESHOLD: null }), &percent, json!([null, null])),
            (
                json!({ THRESHOLD: "", THRESHOLD_UNIT: "percent" }),
                &percent,
                json!([null, null]),
            ),
            (json!({ THRESHOLD_UNIT: null }), &none, json!([null, null])),
        ] {
            assert_eq!(
                unusual(sent.clone(), Some(saved.clone())),
                Ok(written),
                "{sent} over {saved}"
            );
        }
        let threshold = refused(&unusual_day_error());
        for (sent, saved, error) in [
            (json!({ THRESHOLD: 1001 }), &percent, &threshold),
            (json!({ THRESHOLD_UNIT: "percent" }), &amount, &threshold),
            (json!({ THRESHOLD_UNIT: "percent" }), &none, &threshold),
            (json!({ THRESHOLD_UNIT: "amount" }), &none, &threshold),
            (
                json!({ THRESHOLD_UNIT: null }),
                &percent,
                &refused(UNUSUAL_DAY_UNIT_ERROR),
            ),
        ] {
            assert_eq!(
                unusual(sent.clone(), Some(saved.clone())).as_ref(),
                Err(error),
                "{sent} over {saved}"
            );
        }
    }

    /// What a write has a budget count: its scope and what the scope needs.
    fn counted(sent: Value, saved: Option<Value>) -> Result<Value, DbError> {
        let written = shape(&row(sent), saved.map(row).as_ref())?;
        let named = ["cloudAccountId", "cloudCostGroupId", "filterRules"]
            .map(|column| &written[column])
            .into_iter()
            .filter(|value| !value.is_null())
            .collect::<Vec<_>>();
        Ok(json!([written["scope"], named]))
    }

    fn aws_only() -> Value {
        json!([{ "conditions": [{ "field": "provider", "operator": "is", "values": ["aws"] }] }])
    }

    #[test]
    fn a_new_budget_that_names_no_scope_counts_what_it_is_given() {
        for (sent, written) in [
            (json!({}), json!(["allAccounts", []])),
            (json!({ "cloudAccountId": "a" }), json!(["account", ["a"]])),
            (
                json!({ "cloudAccountId": "a", "filterRules": aws_only() }),
                json!(["filter", [aws_only()]]),
            ),
            (
                json!({ "cloudAccountId": "a", "cloudCostGroupId": "g", "filterRules": aws_only() }),
                json!(["costGroup", ["g"]]),
            ),
            (
                json!({ "cloudAccountId": "a", "filterRules": [], "scope": null }),
                json!(["account", ["a"]]),
            ),
            (
                json!({ "scope": "allAccounts", "cloudAccountId": "a" }),
                json!(["allAccounts", []]),
            ),
        ] {
            assert_eq!(counted(sent.clone(), None), Ok(written), "{sent}");
        }
        for (sent, error) in [
            (json!({ "scope": "everything" }), SCOPE_ERROR),
            (json!({ "scope": "account" }), ACCOUNT_ERROR),
            (json!({ "scope": "costGroup" }), COST_GROUP_ERROR),
            (json!({ "scope": "filter", "filterRules": [] }), FILTER_ERROR),
            (
                json!({ "filterRules": [{ "conditions": [] }] }),
                "Rule 1 has no conditions. Add a condition, or remove the rule.",
            ),
            (
                json!({ "filterRules": { "conditions": [] } }),
                "A cost group's rules must be a list. Send each rule as an object with its conditions.",
            ),
        ] {
            assert_eq!(counted(sent.clone(), None), Err(refused(error)), "{sent}");
        }
    }

    #[test]
    fn an_account_a_cost_group_or_a_filter_that_is_sent_decides_what_a_budget_counts() {
        let of_all = json!({ "scope": "allAccounts" });
        let of_account = json!({ "scope": "account", "cloudAccountId": "a" });
        let of_group = json!({ "scope": "costGroup", "cloudCostGroupId": "g" });
        let of_filter = json!({ "scope": "filter", "filterRules": aws_only() });
        for saved in [&of_all, &of_account, &of_group, &of_filter] {
            for (sent, written) in [
                (json!({ "cloudAccountId": "b" }), json!(["account", ["b"]])),
                (
                    json!({ "cloudCostGroupId": "h" }),
                    json!(["costGroup", ["h"]]),
                ),
                (
                    json!({ "filterRules": aws_only() }),
                    json!(["filter", [aws_only()]]),
                ),
                (
                    json!({ "cloudAccountId": "b", "cloudCostGroupId": "h" }),
                    json!(["costGroup", ["h"]]),
                ),
                (
                    json!({ "cloudAccountId": "b", "cloudCostGroupId": null, "scope": "account" }),
                    json!(["account", ["b"]]),
                ),
                (
                    json!({ "scope": "allAccounts" }),
                    json!(["allAccounts", []]),
                ),
            ] {
                assert_eq!(
                    counted(sent.clone(), Some(saved.clone())),
                    Ok(written),
                    "{sent} over {saved}"
                );
            }
        }
        // What does not say what is counted leaves it, and what is counted cannot be emptied.
        for (sent, saved, written) in [
            (
                json!({ "period": "year" }),
                &of_group,
                Ok(json!(["costGroup", ["g"]])),
            ),
            (
                json!({ "cloudAccountId": null, "filterRules": [] }),
                &of_group,
                Ok(json!(["costGroup", ["g"]])),
            ),
            (
                json!({ "cloudAccountId": null }),
                &of_account,
                Err(refused(ACCOUNT_ERROR)),
            ),
            (
                json!({ "filterRules": [] }),
                &of_filter,
                Err(refused(FILTER_ERROR)),
            ),
            // One that was saved before budgets had a scope.
            (
                json!({ "period": "year" }),
                &json!({ "scope": "allAccounts", "cloudAccountId": "a" }),
                Ok(json!(["account", ["a"]])),
            ),
        ] {
            assert_eq!(
                counted(sent.clone(), Some(saved.clone())),
                written,
                "{sent} over {saved}"
            );
        }
    }

    #[test]
    fn a_quarter_is_never_split_and_a_plan_by_month_is_the_amount() -> Result<(), DbError> {
        let quarter = row(json!({
            "scope": "account",
            "cloudAccountId": "a",
            "cloudCostGroupId": "g",
            "period": "quarter",
            "planSplit": "byMonth",
            "monthlyAmount": 50,
        }));
        let written = shape(&quarter, None)?;
        assert_eq!(written["cloudAccountId"], json!("a"));
        assert_eq!(written["cloudCostGroupId"], Value::Null);
        assert_eq!(written["period"], json!("quarter"));
        assert_eq!(written["planSplit"], json!("none"));
        assert_eq!(written["monthlyAmount"], json!(50));
        for (column, value, error) in [
            ("period", "week", PERIOD_ERROR),
            ("planSplit", "daily", PLAN_SPLIT_ERROR),
            ("period", "year", MONTHLY_PLAN_ERROR),
        ] {
            let sent = row(json!({ column: value }));
            assert_eq!(shape(&sent, Some(&quarter)), Err(refused(error)), "{value}");
        }
        let year = row(json!({ "period": "year", "monthlyPlan": vec![1; 12] }));
        let written = shape(&year, Some(&quarter))?;
        assert_eq!(written["planSplit"], json!("byMonth"));
        assert_eq!(written["monthlyAmount"], json!(12));
        // An amount that is sent alone is refused where it is not that total.
        let planned = written;
        for (sent, amount) in [
            (
                json!({ "monthlyAmount": 50 }),
                Err(refused(PLANNED_AMOUNT_ERROR)),
            ),
            (json!({ "monthlyAmount": 12 }), Ok(json!(12))),
            (json!({ "monthlyAmount": null }), Ok(json!(12))),
            (
                json!({ "monthlyAmount": 50, "monthlyPlan": vec![2; 12] }),
                Ok(json!(24)),
            ),
            (
                json!({ "monthlyAmount": 50, "planSplit": "equal" }),
                Ok(json!(50)),
            ),
            (
                json!({ "monthlyAmount": 50, "period": "month" }),
                Ok(json!(50)),
            ),
        ] {
            let written = shape(&row(sent.clone()), Some(&planned));
            let written = written.map(|written| written["monthlyAmount"].clone());
            assert_eq!(written, amount, "{sent}");
        }
        // Left out, the period and the plan are the first of their words.
        let written = shape(&PgRow::new(), None)?;
        assert_eq!(written["period"], json!("month"));
        assert_eq!(written["planSplit"], json!("none"));
        assert_eq!(written["monthlyPlan"], Value::Null);
        Ok(())
    }
}
