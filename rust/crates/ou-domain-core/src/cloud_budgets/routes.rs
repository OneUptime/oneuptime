//! `CloudBudgetAPI`'s routes (#11008), each read as the person asking may read the budget and
//! the costs, on the budget's cost basis (or the one asked for, else the project's):
//!
//! - `POST /cloud-budget/:budgetId/spend`: a budget's period month by month - what each month
//!   cost or is on course to cost, against its share of a split year - this month's days, the
//!   full months before them, the forecast of the months ahead and what cost the most
//!   (`CloudBudgetPageResult`). A budget's page reads it.
//! - `POST /cloud-budget/forecast`: a scope's forecast - every account, one account or a filter
//!   of services, Regions and tags - this month and up to 24 months ahead, how it was made, and
//!   a what-if (`CloudCostForecastResult`). The Forecast page reads it.
//!
//! A cost group's figures need the cost groups' allocation, which this server does not port
//! yet (#14581): both routes refuse a cost group, saying so, before any cost is read. Someone
//! who may not read costs is refused by the costs' own read scope, in its words.

use super::budget::{
    check_window, project_window, read_fiscal_year_start_month, BudgetPeriod, BudgetScope,
    PlanSplit, WindowSpend,
};
use super::costs::{
    add_days, project_month_cost, start_of_month, CostBasis, DailyTotals, MonthProjection,
    CLOUD_COST_HISTORY_DAYS, DEFAULT_COST_BASIS,
};
use super::evaluator::{days_window, read_app_facts, BudgetFailure};
use super::forecast::{apply_growth, forecast, Current, Forecast, MONTHS_AHEAD};
use super::page::{page_days, page_months, planned_to_date, read_forecast_request, scope_text};
use super::rules::{load_facts, read_rules, rule_fields, Facts, Field, Rule};
use super::spend_reader::{history_window, CostReadError, ScopeRead};
use super::words::{to_day, to_month};
use crate::{
    assert_authenticated_project_principal, assert_tenant_scoped, parse_json_object, DomainError,
};
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::routing::post;
use axum::{Json, Router};
use bytes::Bytes;
use chrono::{NaiveDate, SecondsFormat, Utc};
use ou_analytics_api::cloud_cost::reader::{caller_reading_as, CloudCostReader};
use ou_analytics_api::cloud_cost::summary::{read_summary_currency, totals_currency};
use ou_base_api::{authenticate_request, AuthRequestInput, AuthResolver};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::server_products::{ProductKey, ServerProducts};
use ou_db_pg::{InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_schema_ir::find_pg_table;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use uuid::Uuid;

/// What a cost group's figures answer until the allocation is ported (#14581).
pub const COST_GROUP_FIGURES_NOT_SERVED: &str =
    "The figures of a cost group are not served by this OneUptime server yet.";

/// What a budget the caller cannot find is answered.
pub const BUDGET_NOT_FOUND: &str =
    "This budget was not found. It may have been deleted, or you may not have access to it.";

/// What a budget whose cost group is gone is answered.
pub const COST_GROUP_GONE: &str =
    "This budget's cost group was deleted. Edit the budget to choose another group, or delete it.";

/// The services a budget's page names, at most (`readTopServices(…, 5)`).
const TOP_SERVICES: usize = 5;

/// The columns a budget's spend is worked out from (`CLOUD_BUDGET_SPEND_SELECT`): its scope,
/// amount, period and basis, and nothing else.
const SPEND_SELECT: [&str; 13] = [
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

/// The columns of `CloudCostV1` a scope's read reads.
const COST_COLUMNS: [&str; 14] = [
    "projectId",
    "day",
    "currency",
    "cloudAccountId",
    "accountId",
    "provider",
    "service",
    "region",
    "resourceId",
    "tags",
    "cost",
    "amortizedCost",
    "netCost",
    "costInUsd",
];

/// What the budget routes read with.
#[derive(Clone)]
pub struct BudgetRoutesState {
    /// Who asks.
    pub auth: Arc<dyn AuthResolver>,
    /// The budgets, the projects' settings and the rules' facts.
    pub pool: PgPool,
    /// The costs.
    pub clickhouse: Option<ClickHouseClient>,
    /// Whether Cloud is on.
    pub products: Arc<ServerProducts>,
}

impl std::fmt::Debug for BudgetRoutesState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BudgetRoutesState").finish_non_exhaustive()
    }
}

/// The budget routes, under `/api` as the server mounts them.
pub fn routes(state: Arc<BudgetRoutesState>) -> Router {
    Router::new()
        .route("/cloud-budget/forecast", post(forecast_route))
        .route("/cloud-budget/{id}/spend", post(spend_route))
        .with_state(state)
}

fn iso_now() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn internal(error: impl std::fmt::Display) -> DomainError {
    DomainError::Internal(error.to_string())
}

fn cost_read_failed(error: CostReadError) -> DomainError {
    DomainError::Internal(error.to_string())
}

fn budget_failed(error: BudgetFailure) -> DomainError {
    DomainError::Internal(error.to_string())
}

/// `readProps`: who asks - a principal of the project, or a master admin naming one - and the
/// project they ask about.
async fn caller(
    state: &BudgetRoutesState,
    headers: &HeaderMap,
    query: HashMap<String, String>,
    body: &Bytes,
) -> Result<(InteractionProps, String, Map<String, Value>), DomainError> {
    let payload = parse_json_object(body)?;
    let input = AuthRequestInput {
        path_params: HashMap::new(),
        query_params: query,
        headers: headers.clone(),
        body: Some(payload.clone()),
    };
    let props = authenticate_request(state.auth.as_ref(), &input).await?;
    let project_id = assert_tenant_scoped(&props)?;
    if !props.is_master_admin {
        assert_authenticated_project_principal(&props, &project_id)?;
    }
    Ok((props, project_id, payload))
}

fn clickhouse(state: &BudgetRoutesState) -> Result<&ClickHouseClient, DomainError> {
    state.clickhouse.as_ref().ok_or_else(|| {
        DomainError::ServiceUnavailable(
            "Cloud costs are read from ClickHouse, which this OneUptime server has none of."
                .to_string(),
        )
    })
}

fn project_uuid(project_id: &str) -> Result<Uuid, DomainError> {
    Uuid::parse_str(project_id.trim())
        .map_err(|_| DomainError::BadData("The project's ID is not valid.".to_string()))
}

/// `getCostBasisOfProject`: the project's basis, or the default (amortized).
async fn project_basis(pool: &PgPool, project_id: Uuid) -> Result<CostBasis, DomainError> {
    let stored: Option<String> = sqlx::query_scalar(
        r#"SELECT "costBasis" FROM "CloudCostSetting"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(internal)?
    .flatten();
    Ok(CostBasis::read(stored.as_deref()).unwrap_or(DEFAULT_COST_BASIS))
}

/// `getProjectCurrency`: the currency the project's costs are in, by its accounts' summaries
/// (`getCloudCostTotalsCurrency`).
async fn project_currency(pool: &PgPool, project_id: Uuid) -> Result<String, DomainError> {
    let summaries: Vec<Option<Value>> = sqlx::query_scalar(
        r#"SELECT "costSummary" FROM "CloudAccount"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC LIMIT 1000"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(internal)?;
    let currencies: Vec<_> = summaries
        .iter()
        .filter_map(|summary| read_summary_currency(summary.as_ref()))
        .collect();
    Ok(totals_currency(currencies.iter()).to_uppercase())
}

/// A scope's read as the person asking may read it - narrowed to what their grants reach of
/// the costs - with what its filter's rules read beyond a cost's own columns.
#[allow(clippy::too_many_arguments)]
async fn scope_read(
    state: &BudgetRoutesState,
    client: &ClickHouseClient,
    props: &InteractionProps,
    project_id: Uuid,
    scope: BudgetScope,
    cloud_account_id: Option<Uuid>,
    rules: Vec<Rule>,
    currency: String,
    basis: CostBasis,
) -> Result<ScopeRead, DomainError> {
    let caller = caller_reading_as(props, &state.pool)
        .await
        .map_err(crate::cloud_cost_reports::routes::domain_error)?;
    let columns: Vec<String> = COST_COLUMNS.iter().map(ToString::to_string).collect();
    let narrowed = CloudCostReader::new(client, &caller)
        .caller_where(&columns)
        .map_err(crate::cloud_cost_reports::routes::domain_error)?;
    let facts = if scope == BudgetScope::Filter && !rules.is_empty() {
        load_facts(&state.pool, project_id, &rules)
            .await
            .map_err(internal)?
    } else {
        Facts::default()
    };
    Ok(ScopeRead {
        project_id,
        scope,
        cloud_account_id: if scope == BudgetScope::Account {
            cloud_account_id
        } else {
            None
        },
        rules,
        facts,
        currency,
        basis,
        caller: Some(narrowed),
    })
}

/// What a page reads of a scope's costs (`CloudBudgetFiguresRead`).
#[derive(Debug, Clone)]
struct PageFigures {
    daily_totals: DailyTotals,
    past_months: BTreeMap<String, f64>,
    month: MonthProjection,
    forecast: Forecast,
}

/// `CloudBudgetFigures.readHistory`: this month's days and the week before them, and the full
/// months kept - from the oldest kept in full (or `start`, when earlier) to the end of last
/// month.
async fn read_history(
    client: &ClickHouseClient,
    read: &ScopeRead,
    today: NaiveDate,
    start: Option<NaiveDate>,
) -> Result<(DailyTotals, BTreeMap<String, f64>), DomainError> {
    let (days_start, days_last) = days_window(today);
    let last_month_end = add_days(start_of_month(today), -1);
    let mut first = history_window(today, CLOUD_COST_HISTORY_DAYS).map(|(start, _)| start);
    if let Some(start) = start {
        if first.is_none_or(|first| start < first) {
            first = Some(start);
        }
    }
    let daily_totals = read
        .read_days(client, days_start, days_last)
        .await
        .map_err(cost_read_failed)?;
    let past_months = match first {
        Some(first) if first <= last_month_end => read
            .read_months(client, first, last_month_end)
            .await
            .map_err(cost_read_failed)?,
        _ => BTreeMap::new(),
    };
    Ok((daily_totals, past_months))
}

/// `CloudBudgetFigures.toForecast`: a forecast of the months ahead, from the months read and
/// this month.
fn to_forecast(
    daily_totals: &DailyTotals,
    past_months: &BTreeMap<String, f64>,
    today: NaiveDate,
    months_ahead: i64,
) -> (MonthProjection, Forecast) {
    let month = project_month_cost(daily_totals, today);
    let this_month = to_month(today);
    let forecast = forecast(
        past_months,
        Current {
            month: &this_month,
            spent: month.month_to_date,
            projected: month.projected_month,
            daily_pace: month.daily_pace.unwrap_or(0.0),
        },
        Some(months_ahead),
    );
    (month, forecast)
}

/// A budget as the person asking may read it, with the columns its spend is worked out from.
async fn find_budget(
    state: &BudgetRoutesState,
    props: &InteractionProps,
    project_id: &str,
    budget_id: &str,
) -> Result<Map<String, Value>, DomainError> {
    let table = find_pg_table("CloudBudget")
        .ok_or_else(|| DomainError::Internal("CloudBudget missing from Schema-IR".to_string()))?;
    let store = PgService::new(
        Arc::new(SqlxPgExecutor::new(state.pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let mut query = Map::new();
    query.insert("_id".to_string(), json!(budget_id));
    query.insert("projectId".to_string(), json!(project_id));
    let select: Map<String, Value> = SPEND_SELECT
        .iter()
        .map(|column| ((*column).to_string(), json!(true)))
        .collect();
    let found = store
        .find_by(table, query, Some(&select), None, 0, 1, props, false)
        .await?;
    found
        .rows
        .into_iter()
        .next()
        .ok_or_else(|| DomainError::NotFound(BUDGET_NOT_FOUND.to_string()))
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

/// A window's spend so far and on course.
fn window_json(spend: &WindowSpend) -> (f64, f64) {
    (spend.spent, spend.projected)
}

/// How the API names a period.
fn period_text(period: BudgetPeriod) -> &'static str {
    match period {
        BudgetPeriod::Month => "month",
        BudgetPeriod::Quarter => "quarter",
        BudgetPeriod::Year => "year",
    }
}

/// `POST /cloud-budget/:budgetId/spend`.
async fn spend_route(
    State(state): State<Arc<BudgetRoutesState>>,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    state
        .products
        .assert_product_is_on(ProductKey::Cloud)
        .await?;
    let (props, project_id, _) = caller(&state, &headers, query, &body).await?;
    let budget_id = Uuid::parse_str(id.trim())
        .map(|id| id.to_string())
        .map_err(|_| DomainError::BadData("The budget's ID is not valid.".to_string()))?;
    let row = find_budget(&state, &props, &project_id, &budget_id).await?;
    let account_id = id_of(&row, "cloudAccountId");
    let scope = BudgetScope::read(text(&row, "scope"), account_id.is_some());
    if scope == BudgetScope::CostGroup {
        if id_of(&row, "cloudCostGroupId").is_none() {
            return Err(DomainError::NotFound(COST_GROUP_GONE.to_string()));
        }
        return Err(DomainError::BadData(format!(
            "{COST_GROUP_FIGURES_NOT_SERVED} The cost groups' allocation (shared costs and their splits) is not ported ({}).",
            super::evaluator::COST_GROUP_ISSUE
        )));
    }
    let project = project_uuid(&project_id)?;
    let client = clickhouse(&state)?;
    let basis = match CostBasis::read(text(&row, "costBasis")) {
        Some(basis) => basis,
        None => project_basis(&state.pool, project).await?,
    };
    let currency = text(&row, "currency").unwrap_or("USD").to_uppercase();
    let today = Utc::now().date_naive();
    let amount = number(&row, "monthlyAmount");
    let window = check_window(
        BudgetPeriod::read(text(&row, "period")),
        read_fiscal_year_start_month(row.get("fiscalYearStartMonth").and_then(Value::as_i64)),
        amount,
        PlanSplit::read(text(&row, "planSplit")),
        row.get("monthlyPlan"),
        today,
    );
    // Node reads rules it cannot read as none (`readFilterRules`).
    let rules = if scope == BudgetScope::Filter {
        read_rules(row.get("filterRules")).unwrap_or_default()
    } else {
        Vec::new()
    };
    let mut read = scope_read(
        &state,
        client,
        &props,
        project,
        scope,
        account_id,
        rules,
        currency.clone(),
        basis,
    )
    .await?;
    if rule_fields(&read.rules).contains(&Field::App) {
        read.facts.apps = read_app_facts(&state.pool, client, &read, &window, today)
            .await
            .map_err(budget_failed)?;
    }
    let (daily_totals, past_months) =
        read_history(client, &read, today, Some(window.period.window.start)).await?;
    let (month, forecast) = to_forecast(&daily_totals, &past_months, today, MONTHS_AHEAD);
    let figures = PageFigures {
        daily_totals,
        past_months,
        month,
        forecast,
    };
    let later_months = figures.forecast.by_month();
    let period = project_window(
        &window.period.window,
        today,
        &figures.past_months,
        &figures.daily_totals,
        Some(&later_months),
    );
    let checked = if window.is_plan_month {
        project_window(
            &window.window,
            today,
            &figures.past_months,
            &figures.daily_totals,
            None,
        )
    } else {
        period.clone()
    };
    let top_services = read
        .read_top_services(client, window.period.window.start, today, TOP_SERVICES)
        .await
        .map_err(cost_read_failed)?;
    let (spent_this_period, projected_this_period) = window_json(&period);
    let latest_day = figures.month.latest_day.clone();
    let mut result = Map::new();
    result.insert("budgetId".to_string(), json!(budget_id));
    result.insert("currency".to_string(), json!(currency));
    result.insert("basis".to_string(), json!(basis.as_str()));
    result.insert(
        "period".to_string(),
        json!({
            "period": period_text(window.period.period),
            "start": to_day(window.period.window.start),
            "lastDay": to_day(window.period.window.last_day),
            "key": window.period.window.key,
            "months": window.period.window.months,
        }),
    );
    result.insert(
        "window".to_string(),
        json!({
            "start": to_day(window.window.start),
            "lastDay": to_day(window.window.last_day),
            "key": window.window.key,
            "isPlanMonth": window.is_plan_month,
            "amount": window.amount,
        }),
    );
    result.insert("amount".to_string(), json!(amount));
    result.insert("spentThisPeriod".to_string(), json!(spent_this_period));
    result.insert(
        "projectedThisPeriod".to_string(),
        json!(projected_this_period),
    );
    result.insert(
        "plannedToDate".to_string(),
        json!(planned_to_date(&window, today, latest_day.as_deref())),
    );
    result.insert("spentThisMonth".to_string(), json!(checked.month_spent));
    result.insert(
        "projectedThisMonth".to_string(),
        json!(checked.month_projected),
    );
    result.insert(
        "months".to_string(),
        Value::Array(page_months(
            &window,
            today,
            &figures.past_months,
            figures.month.month_to_date,
            figures.month.projected_month,
            Some(&figures.forecast),
        )),
    );
    result.insert(
        "history".to_string(),
        Value::Array(
            figures
                .past_months
                .iter()
                .map(|(month, amount)| {
                    json!({"month": month, "amount": super::words::round_cents(*amount)})
                })
                .collect(),
        ),
    );
    result.insert(
        "days".to_string(),
        Value::Array(page_days(&figures.daily_totals, today)),
    );
    result.insert("forecast".to_string(), figures.forecast.to_json());
    result.insert(
        "topServices".to_string(),
        Value::Array(
            top_services
                .iter()
                .map(|(service, amount)| json!({"service": service, "amount": amount}))
                .collect(),
        ),
    );
    if let Some(latest_day) = latest_day {
        result.insert("latestDay".to_string(), json!(latest_day));
    }
    result.insert("readAt".to_string(), json!(iso_now()));
    Ok(Json(Value::Object(result)))
}

/// `POST /cloud-budget/forecast`.
async fn forecast_route(
    State(state): State<Arc<BudgetRoutesState>>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    state
        .products
        .assert_product_is_on(ProductKey::Cloud)
        .await?;
    let (props, project_id, payload) = caller(&state, &headers, query, &body).await?;
    let request = read_forecast_request(&payload)?;
    if request.scope == BudgetScope::CostGroup {
        return Err(DomainError::BadData(format!(
            "{COST_GROUP_FIGURES_NOT_SERVED} The cost groups' allocation (shared costs and their splits) is not ported ({}).",
            super::evaluator::COST_GROUP_ISSUE
        )));
    }
    let project = project_uuid(&project_id)?;
    let client = clickhouse(&state)?;
    let currency = match request.currency.clone() {
        Some(currency) => currency,
        None => project_currency(&state.pool, project).await?,
    };
    let basis = match request.basis {
        Some(basis) => basis,
        None => project_basis(&state.pool, project).await?,
    };
    let today = Utc::now().date_naive();
    let mut read = scope_read(
        &state,
        client,
        &props,
        project,
        request.scope,
        request.cloud_account_id,
        request.filter_rules.clone().unwrap_or_default(),
        currency.clone(),
        basis,
    )
    .await?;
    if rule_fields(&read.rules).contains(&Field::App) {
        // The days an app's billed resources are read over: the history's.
        let window = check_window(
            BudgetPeriod::Month,
            1,
            0.0,
            PlanSplit::None,
            None,
            today,
        );
        read.facts.apps = read_app_facts(&state.pool, client, &read, &window, today)
            .await
            .map_err(budget_failed)?;
    }
    let (daily_totals, past_months) = read_history(client, &read, today, None).await?;
    let (month, made) = to_forecast(&daily_totals, &past_months, today, request.months_ahead);
    let forecast = apply_growth(made, request.growth.clone());
    let mut result = Map::new();
    result.insert("scope".to_string(), json!(scope_text(request.scope)));
    result.insert("currency".to_string(), json!(currency));
    result.insert("basis".to_string(), json!(basis.as_str()));
    result.insert("forecast".to_string(), forecast.to_json());
    if let Some(latest_day) = month.latest_day {
        result.insert("latestDay".to_string(), json!(latest_day));
    }
    result.insert("readAt".to_string(), json!(iso_now()));
    Ok(Json(Value::Object(result)))
}
