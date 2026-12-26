//! A cloud budget as it is written (Node's `CloudBudgetService`, #11008):
//!
//! - an amount above zero, a currency code, the thresholds as whole percents;
//! - a scope with what it needs - an account, a cost group, a filter that reads as a cost
//!   group's rules - and nothing another scope needs, so a budget never names an account it does
//!   not count. A write that names no scope takes the one its other columns say;
//! - a period, a fiscal year's first month from 1 to 12, and a plan only for a yearly budget,
//!   with twelve monthly amounts for one typed by month, whose total becomes the amount;
//! - its own unusual day: a threshold above zero, an amount or a percent.
//!
//! Every record its filter names being the project's is `ou_db_pg`'s project references' check.
//!
//! Once saved, it is compared with what its scope costs, so its page says how far it is at
//! once: the hook queues `Cloud:EvaluateCloudBudgets` for it (Node's `evaluateSoon`), which the
//! worker checks without making the write wait. The same run resolves the alerts of a budget that
//! was turned off or deleted.

use super::budget::{read_monthly_plan, BudgetPeriod, BudgetScope, PlanSplit};
use super::evaluator::EVALUATE_BUDGETS_JOB;
use super::page::{parse_scope, scope_text};
use super::rules::{read_rules, rules_json};
use crate::live_clients::WORKER_QUEUE_NAME;
use async_trait::async_trait;
use ou_db_pg::relation_id::{is_present, read_into_id_column, stamp};
use ou_db_pg::{
    CreateBy, DbError, HookContext, ModelHooks, OnCreate, OnDelete, OnUpdate, PgRow, UpdateBy,
};
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_model_hooks::budgets::{normalize_amount, normalize_thresholds};
use ou_model_hooks::js;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// `CLOUD_BUDGET_AMOUNT_ERROR`.
pub const AMOUNT_ERROR: &str = "The amount must be a number greater than 0.";
/// `CLOUD_BUDGET_CURRENCY_ERROR`.
pub const CURRENCY_ERROR: &str = "The currency must be a three-letter code such as USD or EUR.";
/// `CLOUD_BUDGET_SCOPE_ERROR`.
pub const SCOPE_ERROR: &str =
    "Choose what the budget counts: allAccounts, account, costGroup or filter.";
/// `CLOUD_BUDGET_ACCOUNT_ERROR`.
pub const ACCOUNT_ERROR: &str =
    "Choose the account this budget is for, or make it a budget for every account.";
/// `CLOUD_BUDGET_COST_GROUP_ERROR`.
pub const COST_GROUP_ERROR: &str = "Choose the cost group this budget is for. Cost groups are made under Cloud > Spend > Cost Groups.";
/// `CLOUD_BUDGET_FILTER_ERROR`.
pub const FILTER_ERROR: &str =
    "Add at least one condition to the filter: the services, Regions or tags this budget counts.";
/// `CLOUD_BUDGET_PERIOD_ERROR`.
pub const PERIOD_ERROR: &str = "Choose the budget's period: month, quarter or year.";
/// `CLOUD_BUDGET_FISCAL_YEAR_ERROR`.
pub const FISCAL_YEAR_ERROR: &str =
    "The fiscal year's first month must be a whole number from 1 (January) to 12 (December).";
/// `CLOUD_BUDGET_PLAN_SPLIT_ERROR`.
pub const PLAN_SPLIT_ERROR: &str = "Choose how the year is planned: none, equal or byMonth.";
/// `CLOUD_BUDGET_MONTHLY_PLAN_ERROR`.
pub const MONTHLY_PLAN_ERROR: &str = "A plan by month needs twelve amounts of zero or more, one for each month from the fiscal year's first, and at least one above zero.";
/// `CLOUD_BUDGET_UNUSUAL_DAY_MAX_PERCENT`.
pub const UNUSUAL_DAY_MAX_PERCENT: f64 = 1000.0;
/// `CLOUD_BUDGET_UNUSUAL_DAY_UNIT_ERROR`.
pub const UNUSUAL_DAY_UNIT_ERROR: &str =
    "Say what the unusual day's threshold is: amount or percent.";

/// `CLOUD_BUDGET_UNUSUAL_DAY_ERROR`.
pub fn unusual_day_error() -> String {
    format!(
        "An unusual day's threshold must be a number greater than 0: an amount, or a percent of the usual day up to {}.",
        UNUSUAL_DAY_MAX_PERCENT as i64
    )
}

/// A budget's account and cost group, by their ID columns and their relations.
const ACCOUNT_KEYS: [&str; 2] = ["cloudAccountId", "cloudAccount"];
const COST_GROUP_KEYS: [&str; 2] = ["cloudCostGroupId", "cloudCostGroup"];

/// The columns a budget's scope, period and plan are read from.
const SHAPE_KEYS: [&str; 10] = [
    "scope",
    "cloudAccountId",
    "cloudAccount",
    "cloudCostGroupId",
    "cloudCostGroup",
    "filterRules",
    "period",
    "planSplit",
    "monthlyPlan",
    "monthlyAmount",
];

fn bad(message: impl Into<String>) -> DbError {
    DbError::BadData(message.into())
}

/// `normalizeCurrency`.
pub fn normalize_currency(value: &Value) -> Result<Value, DbError> {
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
pub fn normalize_fiscal_year_start_month(value: &Value) -> Result<Value, DbError> {
    let month = number_of(value);
    if month.fract() != 0.0 || !(1.0..=12.0).contains(&month) {
        return Err(bad(FISCAL_YEAR_ERROR));
    }
    Ok(json!(month as i64))
}

/// `normalizeUnusualDay`: a threshold above zero in its unit (an amount unless it says
/// percent, and a percent at most ten times the usual day), or none at all.
pub fn normalize_unusual_day(
    threshold: Option<&Value>,
    unit: Option<&Value>,
) -> Result<(Value, Value), DbError> {
    let none = match threshold {
        None | Some(Value::Null) => true,
        Some(Value::String(text)) => text.trim().is_empty(),
        _ => false,
    };
    if none {
        return Ok((Value::Null, Value::Null));
    }
    let threshold = threshold.map_or(f64::NAN, number_of);
    if !threshold.is_finite() || threshold <= 0.0 {
        return Err(bad(unusual_day_error()));
    }
    let unit = match unit {
        None | Some(Value::Null) => "amount",
        Some(Value::String(text)) if text.is_empty() => "amount",
        Some(Value::String(text)) if text == "amount" || text == "percent" => text.as_str(),
        Some(_) => return Err(bad(UNUSUAL_DAY_UNIT_ERROR)),
    };
    if unit == "percent" && threshold > UNUSUAL_DAY_MAX_PERCENT {
        return Err(bad(unusual_day_error()));
    }
    Ok((js::number_value(threshold), json!(unit)))
}

/// `inferScope`: the scope a write means - the one it names, else the one its other columns
/// say (a cost group, a filter, an account), else every account.
pub fn infer_scope(
    scope: Option<&Value>,
    cloud_account_id: Option<&str>,
    cloud_cost_group_id: Option<&str>,
    filter_rules: Option<&Value>,
) -> Result<BudgetScope, DbError> {
    match scope {
        None | Some(Value::Null) => {}
        Some(Value::String(text)) if text.is_empty() => {}
        Some(Value::String(text)) => return parse_scope(text).ok_or_else(|| bad(SCOPE_ERROR)),
        Some(_) => return Err(bad(SCOPE_ERROR)),
    }
    if cloud_cost_group_id.is_some() {
        return Ok(BudgetScope::CostGroup);
    }
    if filter_rules
        .and_then(Value::as_array)
        .is_some_and(|rules| !rules.is_empty())
    {
        return Ok(BudgetScope::Filter);
    }
    Ok(if cloud_account_id.is_some() {
        BudgetScope::Account
    } else {
        BudgetScope::AllAccounts
    })
}

/// What decides a budget's shape, checked (`CloudBudgetShape`).
#[derive(Debug, Clone, PartialEq)]
pub struct Shape {
    pub scope: BudgetScope,
    pub cloud_account_id: Option<String>,
    pub cloud_cost_group_id: Option<String>,
    pub filter_rules: Value,
    pub period: BudgetPeriod,
    pub plan_split: PlanSplit,
    pub monthly_plan: Option<Vec<f64>>,
}

/// The shape a check is made of.
#[derive(Debug, Clone, Copy)]
pub struct ShapeInput<'a> {
    pub scope: BudgetScope,
    pub cloud_account_id: Option<&'a str>,
    pub cloud_cost_group_id: Option<&'a str>,
    pub filter_rules: Option<&'a Value>,
    pub period: Option<&'a Value>,
    pub plan_split: Option<&'a Value>,
    pub monthly_plan: Option<&'a Value>,
}

fn period_text(period: BudgetPeriod) -> &'static str {
    match period {
        BudgetPeriod::Month => "month",
        BudgetPeriod::Quarter => "quarter",
        BudgetPeriod::Year => "year",
    }
}

fn split_text(split: PlanSplit) -> &'static str {
    match split {
        PlanSplit::None => "none",
        PlanSplit::Equal => "equal",
        PlanSplit::ByMonth => "byMonth",
    }
}

fn given(value: Option<&Value>) -> Option<&Value> {
    value.filter(|value| !value.is_null())
}

/// `checkShape`: what its scope needs is there, its filter reads, its plan suits its period.
/// The shape to store: another scope's columns cleared, a month or a quarter unsplit.
pub fn check_shape(input: ShapeInput<'_>) -> Result<Shape, DbError> {
    if input.scope == BudgetScope::Account && input.cloud_account_id.is_none() {
        return Err(bad(ACCOUNT_ERROR));
    }
    if input.scope == BudgetScope::CostGroup && input.cloud_cost_group_id.is_none() {
        return Err(bad(COST_GROUP_ERROR));
    }
    let mut filter_rules = Value::Null;
    if input.scope == BudgetScope::Filter {
        // Refused with what to fix when the rules do not read.
        let rules = read_rules(input.filter_rules).map_err(bad)?;
        if !rules.iter().any(|rule| !rule.conditions.is_empty()) {
            return Err(bad(FILTER_ERROR));
        }
        // Kept as they were read: trimmed, without repeats.
        filter_rules = rules_json(&rules);
    }
    if let Some(period) = given(input.period) {
        if !matches!(period.as_str(), Some("month" | "quarter" | "year")) {
            return Err(bad(PERIOD_ERROR));
        }
    }
    if let Some(split) = given(input.plan_split) {
        if !matches!(split.as_str(), Some("none" | "equal" | "byMonth")) {
            return Err(bad(PLAN_SPLIT_ERROR));
        }
    }
    let period = BudgetPeriod::read(given(input.period).and_then(Value::as_str));
    // A month or a quarter is never split: its amount is the period's.
    let plan_split = if period == BudgetPeriod::Year {
        PlanSplit::read(given(input.plan_split).and_then(Value::as_str))
    } else {
        PlanSplit::None
    };
    let mut monthly_plan = None;
    if plan_split == PlanSplit::ByMonth {
        let plan = read_monthly_plan(input.monthly_plan)
            .filter(|plan| plan.iter().sum::<f64>() > 0.0)
            .ok_or_else(|| bad(MONTHLY_PLAN_ERROR))?;
        monthly_plan = Some(plan);
    } else if given(input.monthly_plan).is_some() {
        // Kept while not used, so a switch back to it finds the months typed.
        monthly_plan = read_monthly_plan(input.monthly_plan);
    }
    Ok(Shape {
        scope: input.scope,
        cloud_account_id: (input.scope == BudgetScope::Account)
            .then(|| input.cloud_account_id.map(str::to_string))
            .flatten(),
        cloud_cost_group_id: (input.scope == BudgetScope::CostGroup)
            .then(|| input.cloud_cost_group_id.map(str::to_string))
            .flatten(),
        filter_rules,
        period,
        plan_split,
        monthly_plan,
    })
}

/// `writeShape`: a checked shape written into a create's or an update's data.
pub fn write_shape(data: &mut Map<String, Value>, shape: &Shape) {
    data.insert("scope".to_string(), json!(scope_text(shape.scope)));
    stamp(data, &ACCOUNT_KEYS, shape.cloud_account_id.as_deref());
    stamp(data, &COST_GROUP_KEYS, shape.cloud_cost_group_id.as_deref());
    data.insert("filterRules".to_string(), shape.filter_rules.clone());
    data.insert("period".to_string(), json!(period_text(shape.period)));
    data.insert("planSplit".to_string(), json!(split_text(shape.plan_split)));
    data.insert(
        "monthlyPlan".to_string(),
        shape
            .monthly_plan
            .as_ref()
            .map_or(Value::Null, |plan| json!(plan)),
    );
    // A plan by month's total is the budget's amount for the year.
    if let (Some(plan), PlanSplit::ByMonth) = (&shape.monthly_plan, shape.plan_split) {
        data.insert(
            "monthlyAmount".to_string(),
            js::number_value(plan.iter().sum::<f64>()),
        );
    }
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
fn sent(data: &Map<String, Value>, column: &str, is_create: bool) -> Option<Value> {
    data.get(column)
        .filter(|value| is_create || !value.is_null())
        .cloned()
}

/// The columns a write sends, each checked and tidied: an edit of the name leaves the rest.
fn normalize_sent(data: &mut Map<String, Value>, is_create: bool) -> Result<(), DbError> {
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
        let account = read_into_id_column(data, &ACCOUNT_KEYS, "Cloud Account")?;
        let group = read_into_id_column(data, &COST_GROUP_KEYS, "Cloud Cost Group")?;
        let scope = infer_scope(
            data.get("scope"),
            account.as_deref(),
            group.as_deref(),
            data.get("filterRules"),
        )?;
        let shape = check_shape(ShapeInput {
            scope,
            cloud_account_id: account.as_deref(),
            cloud_cost_group_id: group.as_deref(),
            filter_rules: data.get("filterRules"),
            period: data.get("period"),
            plan_split: data.get("planSplit"),
            monthly_plan: data.get("monthlyPlan"),
        })?;
        write_shape(data, &shape);
        let amount = normalize_amount(data.get("monthlyAmount"), AMOUNT_ERROR)?;
        data.insert("monthlyAmount".to_string(), amount);
        normalize_sent(data, true)?;
        let (threshold, unit) = normalize_unusual_day(
            data.get("unusualDayThreshold"),
            data.get("unusualDayThresholdUnit"),
        )?;
        data.insert("unusualDayThreshold".to_string(), threshold);
        data.insert("unusualDayThresholdUnit".to_string(), unit);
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
        if data.contains_key("unusualDayThreshold") || data.contains_key("unusualDayThresholdUnit")
        {
            let (threshold, unit) = normalize_unusual_day(
                data.get("unusualDayThreshold"),
                data.get("unusualDayThresholdUnit"),
            )?;
            data.insert("unusualDayThreshold".to_string(), threshold);
            data.insert("unusualDayThresholdUnit".to_string(), unit);
        }
        if !SHAPE_KEYS
            .iter()
            .any(|key| update_by.data.contains_key(*key))
        {
            return Ok(OnUpdate::new(update_by));
        }
        // `checkUpdatedShape`: each budget the update writes, as it would be once written.
        let sends_account = is_present(&update_by.data, &ACCOUNT_KEYS);
        let sends_group = is_present(&update_by.data, &COST_GROUP_KEYS);
        let sent_account =
            read_into_id_column(&mut update_by.data, &ACCOUNT_KEYS, "Cloud Account")?;
        let sent_group =
            read_into_id_column(&mut update_by.data, &COST_GROUP_KEYS, "Cloud Cost Group")?;
        let select: Map<String, Value> = [
            "_id",
            "scope",
            "cloudAccountId",
            "cloudCostGroupId",
            "filterRules",
            "period",
            "planSplit",
            "monthlyPlan",
        ]
        .into_iter()
        .map(|column| (column.to_string(), Value::Bool(true)))
        .collect();
        let budgets = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        let data = update_by.data.clone();
        let mut written = None;
        for budget in budgets {
            let stored_id = |key: &str| budget.get(key).and_then(Value::as_str).map(str::to_string);
            let account = if sends_account {
                sent_account.clone()
            } else {
                stored_id("cloudAccountId")
            };
            let group = if sends_group {
                sent_group.clone()
            } else {
                stored_id("cloudCostGroupId")
            };
            let filter_rules = data.get("filterRules").or(budget.get("filterRules"));
            let names_other_scope = (sends_account && sent_account.is_some())
                || (sends_group && sent_group.is_some())
                || data
                    .get("filterRules")
                    .and_then(Value::as_array)
                    .is_some_and(|rules| !rules.is_empty());
            let scope_sent = data.get("scope");
            let scope = if scope_sent.is_some() {
                infer_scope(
                    scope_sent,
                    account.as_deref(),
                    group.as_deref(),
                    filter_rules,
                )?
            } else {
                // Not written: the stored scope, unless the write names another scope's record.
                infer_scope(
                    if names_other_scope {
                        None
                    } else {
                        budget.get("scope")
                    },
                    account.as_deref(),
                    group.as_deref(),
                    filter_rules,
                )?
            };
            written = Some(check_shape(ShapeInput {
                scope,
                cloud_account_id: account.as_deref(),
                cloud_cost_group_id: group.as_deref(),
                filter_rules,
                period: data.get("period").or(budget.get("period")),
                plan_split: data.get("planSplit").or(budget.get("planSplit")),
                monthly_plan: data.get("monthlyPlan").or(budget.get("monthlyPlan")),
            })?);
        }
        if let Some(shape) = written {
            write_shape(&mut update_by.data, &shape);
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

    #[test]
    fn an_unusual_day_is_a_threshold_above_zero_in_its_unit_or_none() {
        assert_eq!(
            normalize_unusual_day(None, None),
            Ok((Value::Null, Value::Null))
        );
        assert_eq!(
            normalize_unusual_day(Some(&json!(" ")), Some(&json!("percent"))),
            Ok((Value::Null, Value::Null))
        );
        assert_eq!(
            normalize_unusual_day(Some(&json!("50")), None),
            Ok((json!(50), json!("amount")))
        );
        assert_eq!(
            normalize_unusual_day(Some(&json!(200)), Some(&json!("percent"))),
            Ok((json!(200), json!("percent")))
        );
        assert!(normalize_unusual_day(Some(&json!(0)), None).is_err());
        assert!(normalize_unusual_day(Some(&json!(2000)), Some(&json!("percent"))).is_err());
        assert_eq!(
            normalize_unusual_day(Some(&json!(5)), Some(&json!("days"))),
            Err(DbError::BadData(UNUSUAL_DAY_UNIT_ERROR.to_string()))
        );
    }

    #[test]
    fn a_write_that_names_no_scope_takes_the_one_its_columns_say() -> Result<(), DbError> {
        assert_eq!(
            infer_scope(None, Some("a"), None, None)?,
            BudgetScope::Account
        );
        assert_eq!(
            infer_scope(None, Some("a"), Some("g"), None)?,
            BudgetScope::CostGroup
        );
        assert_eq!(
            infer_scope(None, None, None, Some(&json!([{"conditions": []}])))?,
            BudgetScope::Filter
        );
        assert_eq!(
            infer_scope(None, None, None, None)?,
            BudgetScope::AllAccounts
        );
        assert_eq!(
            infer_scope(Some(&json!("allAccounts")), Some("a"), None, None)?,
            BudgetScope::AllAccounts
        );
        assert_eq!(
            infer_scope(Some(&json!("everything")), None, None, None),
            Err(DbError::BadData(SCOPE_ERROR.to_string()))
        );
        Ok(())
    }

    #[test]
    fn a_shape_keeps_what_its_scope_needs_and_a_quarter_is_never_split() -> Result<(), DbError> {
        let input = ShapeInput {
            scope: BudgetScope::Account,
            cloud_account_id: Some("a"),
            cloud_cost_group_id: Some("g"),
            filter_rules: None,
            period: Some(&json!("quarter")),
            plan_split: Some(&json!("byMonth")),
            monthly_plan: None,
        };
        let shape = check_shape(input)?;
        assert_eq!(shape.cloud_account_id.as_deref(), Some("a"));
        assert_eq!(shape.cloud_cost_group_id, None);
        assert_eq!(shape.period, BudgetPeriod::Quarter);
        assert_eq!(shape.plan_split, PlanSplit::None);
        assert_eq!(
            check_shape(ShapeInput {
                cloud_account_id: None,
                ..input
            }),
            Err(DbError::BadData(ACCOUNT_ERROR.to_string()))
        );
        assert_eq!(
            check_shape(ShapeInput {
                period: Some(&json!("week")),
                ..input
            }),
            Err(DbError::BadData(PERIOD_ERROR.to_string()))
        );
        let plan = json!([1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1]);
        let year = check_shape(ShapeInput {
            scope: BudgetScope::AllAccounts,
            period: Some(&json!("year")),
            monthly_plan: Some(&plan),
            ..input
        })?;
        assert_eq!(year.plan_split, PlanSplit::ByMonth);
        let mut data = Map::new();
        write_shape(&mut data, &year);
        assert_eq!(data["monthlyAmount"], json!(12));
        assert_eq!(data["scope"], json!("allAccounts"));
        assert_eq!(data["cloudAccountId"], Value::Null);
        Ok(())
    }
}
