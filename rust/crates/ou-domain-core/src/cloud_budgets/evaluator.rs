//! `Cloud:EvaluateCloudBudgets`, as Node's `CloudBudgetEvaluator.evaluateAll` runs it: first
//! the notices a stopped run left to be told, then each enabled budget - the least recently
//! checked first - compared with what its own scope cost over its own period, on its own
//! basis and in its own currency.
//!
//! A budget of every account, or of one, for a month and with no rule of its own of an
//! unusual day is checked from its accounts' summaries; any other from the costs in
//! ClickHouse. Each threshold passed raises an alert once a window (one below 100% tells the
//! budget's people instead, when it has any who may read it), and so does the window being on
//! course to be passed and each new unusual day. The budget's people own its alerts and its
//! on-call policies are paged. A new window resolves the last one's alerts, and a budget that was
//! changed takes back what is not so of it any more.
//!
//! A budget whose costs cannot be read is not written: what it spent stays as the last check
//! left it, and the run fails, naming it. The other budgets are still checked.

use super::alerts::{
    create_alert, keep_open, open_alert, severity_id, write_and_resolve, NewAlert, OverAlert,
    CLOUD_BUDGETS,
};
use super::budget::{
    check_window, find_unusual_days, is_notice_only, project_window, read_fiscal_year_start_month,
    read_unusual_day_rule, BudgetPeriod, BudgetScope, CheckWindow, PlanSplit, UnusualDayRule,
    WindowSpend,
};
use super::costs::{
    add_days, find_anomalies, forecast_months_ahead, group_by_day, project_month_cost,
    start_of_month, started_anomalies, AnomalyGroup, CostBasis, DailyServiceTotals, DailyTotals,
    ANOMALY_BASELINE_DAYS, ANOMALY_DAYS_JUDGED, CLOUD_COST_HISTORY_DAYS, DEFAULT_COST_BASIS,
};
use super::decide::{
    describe, oldest_anomaly_day, AlertKind, AlertState, AlertWords, AnomalyDay, DecideInput,
    DescribeInput, DescribedWindow, Spend, ALERT_SERVICES, SCOPE_ANOMALY_ROW,
};
use super::notices::{
    budget_link, find_left_part_way, give_up, plan, take_up, tell, threshold_of_occurrence,
    who_can_read, BudgetAlerts, Delivery, NoticeFacts,
};
use super::rules::{read_rules, Facts};
use super::spend_reader::{history_window, ScopeRead};
use super::summaries::{anomaly_days, compute_spend, AccountSummary, CostSummary};
use super::words::{from_day, to_day, to_month};
use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, Utc};
use ou_analytics_api::cloud_cost::allocation::AllocationReader;
use ou_analytics_api::cloud_cost::days::CostWindow;
use ou_analytics_api::AnalyticsApiError;
use ou_db_pg::{DbError, InteractionProps};
use ou_model_hooks::budgets::read_cloud_budget_thresholds;
use ou_runtime::job_failures::one_failed;
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::rotation::{order_for_rotation, read_cursor, RotationRun};
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use uuid::Uuid;

/// The job's name in the catalog.
pub const EVALUATE_BUDGETS_JOB: &str = "Cloud:EvaluateCloudBudgets";

/// At most this many budgets are read a run (`LIMIT_MAX`).
const BUDGETS_PER_RUN: i64 = 10_000;

/// At most this many accounts of a project are read (`LIMIT_PER_PROJECT`).
const ACCOUNTS_PER_PROJECT: i64 = 10_000;

/// At most this many budgets of a project are checked after its costs are read
/// (`LIMIT_PER_PROJECT`).
const BUDGETS_PER_PROJECT: i64 = 10_000;

/// What the scope as a whole is called in an unusual day's words.
const WHOLE_NAME: &str = "the budget's costs as a whole";

/// What every account of the project is called.
const EVERY_ACCOUNT: &str = "every cloud account of the project";

/// A budget, as the evaluator reads it (`CloudBudgetEvaluator.BUDGET_SELECT`).
#[derive(Debug, Clone, Default)]
pub struct Budget {
    /// Its id.
    pub id: Uuid,
    /// Its project.
    pub project_id: Uuid,
    /// Its name.
    pub name: Option<String>,
    /// Whether it is checked.
    pub is_enabled: bool,
    /// What it counts.
    pub scope: Option<String>,
    /// Its account.
    pub cloud_account_id: Option<Uuid>,
    /// Its cost group.
    pub cloud_cost_group_id: Option<Uuid>,
    /// Its filter's rules.
    pub filter_rules: Option<Value>,
    /// What it may cost: a month's, or its period's.
    pub monthly_amount: Option<f64>,
    /// Its currency.
    pub currency: Option<String>,
    /// The basis it counts costs on.
    pub cost_basis: Option<String>,
    /// Its period.
    pub period: Option<String>,
    /// The month its fiscal year starts in.
    pub fiscal_year_start_month: Option<i64>,
    /// How a yearly budget is split into months.
    pub plan_split: Option<String>,
    /// Its own split.
    pub monthly_plan: Option<Value>,
    /// Its thresholds: "80,100".
    pub alert_thresholds: Option<String>,
    /// Whether it alerts when on course to be passed.
    pub alert_on_projection: Option<bool>,
    /// Whether it alerts on an unusual day.
    pub alert_on_anomaly: Option<bool>,
    /// Its own rule of an unusual day.
    pub unusual_day_threshold: Option<f64>,
    /// How that rule is measured.
    pub unusual_day_threshold_unit: Option<String>,
    /// Its alerts' severity.
    pub alert_severity_id: Option<Uuid>,
    /// What it remembers of its window's alerts.
    pub alert_state: Option<Value>,
    /// Whether its cost group's team is told.
    pub notify_cost_group_team: Option<bool>,
    /// This month so far, as last checked.
    pub spent_this_month: Option<f64>,
    /// This month on course, as last checked.
    pub projected_this_month: Option<f64>,
    /// The period so far, as last checked.
    pub spent_this_period: Option<f64>,
    /// The period on course, as last checked.
    pub projected_this_period: Option<f64>,
    /// The on-call policies its alerts page.
    pub on_call_policy_ids: Vec<Uuid>,
    /// The people it tells.
    pub notify_user_ids: Vec<Uuid>,
    /// The teams it tells.
    pub notify_team_ids: Vec<Uuid>,
}

const BUDGET_SELECT: &str = r#"
    SELECT b."_id", b."projectId", b."name", b."isEnabled", b."scope", b."cloudAccountId",
           b."cloudCostGroupId", b."filterRules", b."monthlyAmount"::float8 AS "monthlyAmount",
           b."currency", b."costBasis", b."period", b."fiscalYearStartMonth"::int8 AS "fiscalYearStartMonth",
           b."planSplit", b."monthlyPlan", b."alertThresholds", b."alertOnProjection", b."alertOnAnomaly",
           b."unusualDayThreshold"::float8 AS "unusualDayThreshold", b."unusualDayThresholdUnit",
           b."alertSeverityId", b."alertState", b."notifyCostGroupTeam",
           b."spentThisMonth"::float8 AS "spentThisMonth",
           b."projectedThisMonth"::float8 AS "projectedThisMonth",
           b."spentThisPeriod"::float8 AS "spentThisPeriod",
           b."projectedThisPeriod"::float8 AS "projectedThisPeriod",
           ARRAY(SELECT j."onCallDutyPolicyId" FROM "CloudBudgetOnCallDutyPolicy" j
                   JOIN "OnCallDutyPolicy" p ON p."_id" = j."onCallDutyPolicyId" AND p."deletedAt" IS NULL
                  WHERE j."cloudBudgetId" = b."_id" ORDER BY j."onCallDutyPolicyId") AS "onCallDutyPolicyIds",
           ARRAY(SELECT j."userId" FROM "CloudBudgetNotifyUser" j
                   JOIN "User" u ON u."_id" = j."userId" AND u."deletedAt" IS NULL
                  WHERE j."cloudBudgetId" = b."_id" ORDER BY j."userId") AS "notifyUserIds",
           ARRAY(SELECT j."teamId" FROM "CloudBudgetNotifyTeam" j
                   JOIN "Team" t ON t."_id" = j."teamId" AND t."deletedAt" IS NULL
                  WHERE j."cloudBudgetId" = b."_id" ORDER BY j."teamId") AS "notifyTeamIds"
      FROM "CloudBudget" b"#;

impl Budget {
    fn from_row(row: &sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("_id")?,
            project_id: row.try_get("projectId")?,
            name: row.try_get("name")?,
            is_enabled: row
                .try_get::<Option<bool>, _>("isEnabled")?
                .unwrap_or(false),
            scope: row.try_get("scope")?,
            cloud_account_id: row.try_get("cloudAccountId")?,
            cloud_cost_group_id: row.try_get("cloudCostGroupId")?,
            filter_rules: row.try_get("filterRules")?,
            monthly_amount: row.try_get("monthlyAmount")?,
            currency: row.try_get("currency")?,
            cost_basis: row.try_get("costBasis")?,
            period: row.try_get("period")?,
            fiscal_year_start_month: row.try_get("fiscalYearStartMonth")?,
            plan_split: row.try_get("planSplit")?,
            monthly_plan: row.try_get("monthlyPlan")?,
            alert_thresholds: row.try_get("alertThresholds")?,
            alert_on_projection: row.try_get("alertOnProjection")?,
            alert_on_anomaly: row.try_get("alertOnAnomaly")?,
            unusual_day_threshold: row.try_get("unusualDayThreshold")?,
            unusual_day_threshold_unit: row.try_get("unusualDayThresholdUnit")?,
            alert_severity_id: row.try_get("alertSeverityId")?,
            alert_state: row.try_get("alertState")?,
            notify_cost_group_team: row.try_get("notifyCostGroupTeam")?,
            spent_this_month: row.try_get("spentThisMonth")?,
            projected_this_month: row.try_get("projectedThisMonth")?,
            spent_this_period: row.try_get("spentThisPeriod")?,
            projected_this_period: row.try_get("projectedThisPeriod")?,
            on_call_policy_ids: row.try_get("onCallDutyPolicyIds")?,
            notify_user_ids: row.try_get("notifyUserIds")?,
            notify_team_ids: row.try_get("notifyTeamIds")?,
        })
    }

    /// The budget's name, as an alert names it.
    fn display_name(&self) -> &str {
        self.name
            .as_deref()
            .filter(|name| !name.is_empty())
            .unwrap_or("Cloud budget")
    }

    /// Its currency, upper case (`(budget.currency || "USD").toUpperCase()`).
    fn currency(&self) -> String {
        self.currency
            .as_deref()
            .filter(|c| !c.is_empty())
            .unwrap_or("USD")
            .to_uppercase()
    }

    /// `Number(budget.monthlyAmount) || 0`.
    fn amount(&self) -> f64 {
        self.monthly_amount.filter(|a| a.is_finite()).unwrap_or(0.0)
    }

    fn scope(&self) -> BudgetScope {
        BudgetScope::read(self.scope.as_deref(), self.cloud_account_id.is_some())
    }

    /// The shares it alerts at, in percent, lowest first.
    fn thresholds(&self) -> Vec<f64> {
        let stored = json!(self.alert_thresholds.as_deref().unwrap_or_default());
        let thresholds = read_cloud_budget_thresholds(&stored).into_iter();
        thresholds.map(|threshold| threshold as f64).collect()
    }

    fn alerts_on_projection(&self) -> bool {
        self.alert_on_projection != Some(false)
    }

    fn unusual_day_rule(&self) -> Option<UnusualDayRule> {
        read_unusual_day_rule(
            self.unusual_day_threshold,
            self.unusual_day_threshold_unit.as_deref(),
        )
    }

    /// `isSummaryBudget`: every account, or one, for a month, with no rule of its own of an
    /// unusual day - checked from the accounts' summaries.
    pub fn is_summary_budget(&self) -> bool {
        matches!(
            self.scope(),
            BudgetScope::AllAccounts | BudgetScope::Account
        ) && BudgetPeriod::read(self.period.as_deref()) == BudgetPeriod::Month
            && self.unusual_day_rule().is_none()
    }

    fn check_window(&self, today: NaiveDate) -> CheckWindow {
        check_window(
            BudgetPeriod::read(self.period.as_deref()),
            read_fiscal_year_start_month(self.fiscal_year_start_month),
            self.amount(),
            PlanSplit::read(self.plan_split.as_deref()),
            self.monthly_plan.as_ref(),
            today,
        )
    }

    /// The costs it counts, as it keeps them with what it told of them: on `basis`, those that
    /// `rules` match, its filter's or its cost group's.
    fn counted_costs(&self, basis: CostBasis, rules: Option<&Value>) -> Value {
        json!({
            "currency": self.currency(),
            "basis": basis.as_str(),
            "scope": self.scope,
            "cloudAccountId": self.cloud_account_id,
            "cloudCostGroupId": self.cloud_cost_group_id,
            "rules": rules,
        })
    }
}

/// Why a budget was not checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BudgetFailure {
    /// Its costs could not be read: nothing was written.
    CostRead(String),
    /// The database could not be read or written.
    Database(String),
}

impl std::fmt::Display for BudgetFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::CostRead(message) | Self::Database(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for BudgetFailure {}

impl From<AnalyticsApiError> for BudgetFailure {
    fn from(err: AnalyticsApiError) -> Self {
        Self::CostRead(format!("The budget's costs could not be read: {err}"))
    }
}

impl From<sqlx::Error> for BudgetFailure {
    fn from(err: sqlx::Error) -> Self {
        Self::Database(format!("The database could not be read or written: {err}"))
    }
}

impl From<DbError> for BudgetFailure {
    fn from(err: DbError) -> Self {
        Self::Database(format!("The database could not be read or written: {err}"))
    }
}

/// What a check found (`CloudBudgetCheck`).
#[derive(Debug, Clone)]
pub struct Check {
    /// The window checked.
    pub window: CheckWindow,
    /// What was spent.
    pub spend: Spend,
    /// This month so far.
    pub month_spent: f64,
    /// This month on course.
    pub month_projected: f64,
    /// The period so far.
    pub period_spent: f64,
    /// The period on course.
    pub period_projected: f64,
    /// The unusual days found.
    pub anomaly_days: Vec<AnomalyDay>,
    /// What the budget counts, in words.
    pub scope: String,
    /// The costs it counts, as it keeps them with what it told of them.
    pub costs: Value,
    /// The window, in words, of a budget checked from costs.
    pub described_window: Option<DescribedWindow>,
    /// How its costs were read, of a budget checked from costs.
    pub read: Option<ScopeRead>,
    /// Its cost group's team.
    pub cost_group_team_id: Option<Uuid>,
    /// The basis its costs are on.
    pub basis: CostBasis,
}

/// What a budget's costs over its window came to (`CloudBudgetFiguresRead`).
#[derive(Debug, Clone, Default)]
pub struct Figures {
    /// Its period's.
    pub period: WindowSpend,
    /// The window checked: its period's, or this month's of a yearly plan.
    pub window: WindowSpend,
}

/// `CloudBudgetFigures.getDaysWindow`: the days read by the day - this month's, and at least
/// the eight before today for the pace.
pub(crate) fn days_window(today: NaiveDate) -> (NaiveDate, NaiveDate) {
    let month_start = start_of_month(today);
    let week_back = add_days(today, -8);
    (week_back.min(month_start), today)
}

/// Every day a check of `window` reads: its period and window, the week before today, the days
/// an unusual one is judged against and the full months a forecast is made from.
pub(crate) fn checked_days(window: &CheckWindow, today: NaiveDate) -> CostWindow {
    let history = history_window(today, CLOUD_COST_HISTORY_DAYS).map(|(start, _)| start);
    let start = [
        window.window.start,
        days_window(today).0,
        add_days(today, -(ANOMALY_DAYS_JUDGED + ANOMALY_BASELINE_DAYS)),
    ]
    .into_iter()
    .chain(history)
    .fold(window.period.window.start, NaiveDate::min);
    CostWindow {
        start,
        last_day: today,
    }
}

/// `CloudBudgetFigures.read`: the period's costs so far and on course - the months after this
/// one as forecast from the months before it - and the window's.
pub async fn read_figures(
    reader: &AllocationReader<'_>,
    read: &ScopeRead,
    window: &CheckWindow,
    today: NaiveDate,
) -> Result<Figures, AnalyticsApiError> {
    let this_month = to_month(today);
    let period_months = &window.period.window.months;
    let has_earlier_months = period_months.iter().any(|month| *month < this_month);
    let wants_forecast = period_months.iter().any(|month| *month > this_month);
    let (days_start, days_last) = days_window(today);
    let last_month_end = add_days(start_of_month(today), -1);
    let daily_totals: DailyTotals = read.read_days(reader, days_start, days_last).await?;
    let months_start = if wants_forecast {
        let history_start = history_window(today, CLOUD_COST_HISTORY_DAYS).map(|(start, _)| start);
        let period_start = window.period.window.start;
        Some(match history_start {
            Some(start) if start <= period_start => start,
            _ => period_start,
        })
    } else if has_earlier_months {
        Some(window.period.window.start)
    } else {
        None
    };
    let past_months: BTreeMap<String, f64> = match months_start {
        Some(start) if start <= last_month_end => {
            read.read_months(reader, start, last_month_end).await?
        }
        _ => BTreeMap::new(),
    };
    let month = project_month_cost(&daily_totals, today);
    let later_months = wants_forecast
        .then(|| forecast_months_ahead(&past_months, &this_month, month.daily_pace.unwrap_or(0.0)));
    let period = project_window(
        &window.period.window,
        today,
        &past_months,
        &daily_totals,
        later_months.as_ref(),
    );
    let window_spend = if window.is_plan_month {
        project_window(&window.window, today, &past_months, &daily_totals, None)
    } else {
        period.clone()
    };
    Ok(Figures {
        period,
        window: window_spend,
    })
}

/// `getScopeAnomalyDays`: the unusual days of the budget's own costs of the last week that
/// started then - by its own rule, or as an account's are found.
pub fn scope_anomaly_days(
    totals: &DailyServiceTotals,
    rule: Option<&UnusualDayRule>,
    scope: &str,
    today: NaiveDate,
) -> Vec<AnomalyDay> {
    let latest_day = totals
        .iter()
        .filter(|(_, services)| services.values().sum::<f64>() != 0.0)
        .map(|(day, _)| day.clone())
        .max();
    let anomalies = match rule {
        Some(rule) => find_unusual_days(totals, latest_day.as_deref(), rule),
        None => find_anomalies(totals, latest_day.as_deref()),
    };
    let oldest = oldest_anomaly_day(today);
    let grouped = group_by_day(&anomalies);
    let started: Vec<AnomalyGroup> = if rule.is_some() {
        grouped
            .iter()
            .filter(|group| {
                let day_before = from_day(&group.day).map(|day| to_day(add_days(day, -1)));
                !grouped
                    .iter()
                    .any(|other| Some(&other.day) == day_before.as_ref())
            })
            .cloned()
            .collect()
    } else {
        started_anomalies(&grouped)
    };
    started
        .into_iter()
        .filter(|group| group.day.as_str() >= oldest.as_str())
        .map(|group| AnomalyDay {
            account_row_id: SCOPE_ANOMALY_ROW.to_string(),
            account_scope: scope.to_string(),
            day: group.day,
            anomalies: group.anomalies,
        })
        .collect()
}

/// `getCloudProviderLabel`.
fn provider_label(provider: &str) -> String {
    match provider {
        "aws" => "AWS".to_string(),
        "gcp" => "Google Cloud".to_string(),
        "azure" => "Azure".to_string(),
        other => other.to_string(),
    }
}

/// `getAccountScope`: "the web account (AWS 123456789012)".
pub fn account_scope(
    name: Option<&str>,
    provider: Option<&str>,
    account_id: Option<&str>,
) -> String {
    let account_id = account_id.unwrap_or_default();
    let shown = name.filter(|n| !n.is_empty()).unwrap_or(account_id);
    format!(
        "the {shown} account ({} {account_id})",
        provider_label(provider.unwrap_or_default())
    )
}

/// What a budget's scope is called, and its cost group's team and rules (`getScopeWords`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct ScopeWords {
    words: String,
    cost_group_team_id: Option<Uuid>,
    cost_group_rules: Option<Value>,
}

/// The people of a budget (`getPeople`).
#[derive(Debug, Clone, Default)]
struct People {
    readers: Vec<Uuid>,
    owner_user_ids: Vec<Uuid>,
    owner_team_ids: Vec<Uuid>,
}

/// One run of the evaluator (`EvaluationRun`): what it read once for every budget.
#[derive(Debug)]
pub struct Evaluator<'a> {
    deps: &'a ExecutorDeps,
    /// OneUptime itself: a check reads every cost of its project.
    server: InteractionProps,
    project_names: HashMap<Uuid, String>,
    project_bases: HashMap<Uuid, CostBasis>,
}

impl<'a> Evaluator<'a> {
    /// A run reading and writing through `deps`.
    pub fn new(deps: &'a ExecutorDeps) -> Self {
        Self {
            deps,
            server: InteractionProps::root(),
            project_names: HashMap::new(),
            project_bases: HashMap::new(),
        }
    }

    fn pool(&self) -> &PgPool {
        &self.deps.pool
    }

    /// What reads a project's costs, its cost groups and their line items.
    fn costs_of(&self, project_id: Uuid) -> Result<AllocationReader<'_>, BudgetFailure> {
        let client = self.deps.clickhouse.as_ref().ok_or_else(|| {
            BudgetFailure::CostRead(
                "The budget's costs could not be read: the server has no ClickHouse.".to_string(),
            )
        })?;
        Ok(AllocationReader::new(
            client,
            self.pool(),
            &self.server,
            project_id,
        ))
    }

    /// The enabled budgets, the newest first, as Node's `findBy` reads them; the run visits
    /// them in its own order ([`ou_workers::rotation`]).
    pub async fn enabled_budgets(&self) -> Result<Vec<Budget>, sqlx::Error> {
        let sql = format!(
            r#"{BUDGET_SELECT}
               WHERE b."deletedAt" IS NULL AND b."isEnabled" = TRUE
               ORDER BY b."createdAt" DESC, b."_id" ASC
               LIMIT $1"#
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(BUDGETS_PER_RUN)
            .fetch_all(self.pool())
            .await?;
        rows.iter().map(Budget::from_row).collect()
    }

    /// The enabled budgets of one project, the newest first.
    pub async fn project_budgets(&self, project_id: Uuid) -> Result<Vec<Budget>, sqlx::Error> {
        let sql = format!(
            r#"{BUDGET_SELECT}
               WHERE b."deletedAt" IS NULL AND b."isEnabled" = TRUE AND b."projectId" = $1
               ORDER BY b."createdAt" DESC, b."_id" ASC
               LIMIT $2"#
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(project_id)
            .bind(BUDGETS_PER_PROJECT)
            .fetch_all(self.pool())
            .await?;
        rows.iter().map(Budget::from_row).collect()
    }

    /// One budget, unless it is gone.
    pub async fn budget(&self, budget_id: Uuid) -> Result<Option<Budget>, sqlx::Error> {
        let sql = format!(r#"{BUDGET_SELECT} WHERE b."_id" = $1 AND b."deletedAt" IS NULL"#);
        let row = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(budget_id)
            .fetch_optional(self.pool())
            .await?;
        row.as_ref().map(Budget::from_row).transpose()
    }

    /// `getBudgetBasis`: the budget's own basis, or its project's.
    async fn basis_of(&mut self, budget: &Budget) -> Result<CostBasis, sqlx::Error> {
        if let Some(basis) = CostBasis::read(budget.cost_basis.as_deref()) {
            return Ok(basis);
        }
        if let Some(basis) = self.project_bases.get(&budget.project_id) {
            return Ok(*basis);
        }
        let stored: Option<String> = sqlx::query_scalar(
            r#"SELECT "costBasis" FROM "CloudCostSetting"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC LIMIT 1"#,
        )
        .bind(budget.project_id)
        .fetch_optional(self.pool())
        .await?
        .flatten();
        let basis = CostBasis::read(stored.as_deref()).unwrap_or(DEFAULT_COST_BASIS);
        self.project_bases.insert(budget.project_id, basis);
        Ok(basis)
    }

    async fn project_name(&mut self, project_id: Uuid) -> Result<String, sqlx::Error> {
        if let Some(name) = self.project_names.get(&project_id) {
            return Ok(name.clone());
        }
        let name: Option<String> = sqlx::query_scalar(
            r#"SELECT "name" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_optional(self.pool())
        .await?
        .flatten();
        let name = name.unwrap_or_default();
        self.project_names.insert(project_id, name.clone());
        Ok(name)
    }

    /// `checkFromSummaries`.
    async fn check_from_summaries(
        &self,
        budget: &Budget,
        today: NaiveDate,
        basis: CostBasis,
    ) -> Result<Check, BudgetFailure> {
        let rows = sqlx::query(
            r#"SELECT "_id", "name", "provider", "accountId", "costSummary" FROM "CloudAccount"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND ($2::uuid IS NULL OR "_id" = $2)
               ORDER BY "createdAt" DESC, "_id" ASC
               LIMIT $3"#,
        )
        .bind(budget.project_id)
        .bind(budget.cloud_account_id)
        .bind(ACCOUNTS_PER_PROJECT)
        .fetch_all(self.pool())
        .await?;
        let mut accounts = Vec::with_capacity(rows.len());
        for row in &rows {
            let id: Uuid = row.try_get("_id")?;
            let name: Option<String> = row.try_get("name")?;
            let provider: Option<String> = row.try_get("provider")?;
            let account_id: Option<String> = row.try_get("accountId")?;
            let summary: Option<Value> = row.try_get("costSummary")?;
            accounts.push(AccountSummary {
                id: id.to_string(),
                scope: account_scope(name.as_deref(), provider.as_deref(), account_id.as_deref()),
                summary: CostSummary::read(summary.as_ref()).map(|s| s.in_basis(basis)),
            });
        }
        let currency = budget.currency();
        let summaries: Vec<Option<CostSummary>> = accounts
            .iter()
            .map(|account| account.summary.clone())
            .collect();
        let spend = compute_spend(&currency, &summaries, today);
        let scope = match (budget.cloud_account_id, accounts.first()) {
            (Some(_), Some(first)) => first.scope.clone(),
            _ => EVERY_ACCOUNT.to_string(),
        };
        Ok(Check {
            window: check_window(
                BudgetPeriod::Month,
                1,
                budget.amount(),
                PlanSplit::read(None),
                None,
                today,
            ),
            month_spent: spend.spent,
            month_projected: spend.projected,
            period_spent: spend.spent,
            period_projected: spend.projected,
            anomaly_days: anomaly_days(&currency, &accounts, today),
            spend,
            scope,
            costs: budget.counted_costs(basis, None),
            described_window: None,
            read: None,
            cost_group_team_id: None,
            basis,
        })
    }

    /// `getScopeWords`: what the budget's scope is called; `None` when its account or cost
    /// group is gone.
    async fn scope_words(
        &self,
        budget: &Budget,
        scope: BudgetScope,
    ) -> Result<Option<ScopeWords>, sqlx::Error> {
        match scope {
            BudgetScope::AllAccounts => Ok(Some(ScopeWords {
                words: EVERY_ACCOUNT.to_string(),
                ..ScopeWords::default()
            })),
            BudgetScope::Filter => Ok(Some(ScopeWords {
                words: "the costs its filter counts".to_string(),
                ..ScopeWords::default()
            })),
            BudgetScope::Account => {
                let Some(account_id) = budget.cloud_account_id else {
                    return Ok(None);
                };
                let row = sqlx::query(
                    r#"SELECT "name", "provider", "accountId" FROM "CloudAccount"
                       WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
                )
                .bind(account_id)
                .bind(budget.project_id)
                .fetch_optional(self.pool())
                .await?;
                let Some(row) = row else {
                    return Ok(None);
                };
                let name: Option<String> = row.try_get("name")?;
                let provider: Option<String> = row.try_get("provider")?;
                let provider_account: Option<String> = row.try_get("accountId")?;
                Ok(Some(ScopeWords {
                    words: account_scope(
                        name.as_deref(),
                        provider.as_deref(),
                        provider_account.as_deref(),
                    ),
                    ..ScopeWords::default()
                }))
            }
            BudgetScope::CostGroup => {
                let Some(group_id) = budget.cloud_cost_group_id else {
                    return Ok(None);
                };
                let row = sqlx::query(
                    r#"SELECT "name", "teamId", "rules" FROM "CloudCostGroup"
                       WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
                )
                .bind(group_id)
                .bind(budget.project_id)
                .fetch_optional(self.pool())
                .await?;
                let Some(row) = row else {
                    return Ok(None);
                };
                let name: Option<String> = row.try_get("name")?;
                Ok(Some(ScopeWords {
                    words: format!(
                        "the {} cost group",
                        name.as_deref()
                            .filter(|n| !n.is_empty())
                            .unwrap_or("cost group")
                    ),
                    cost_group_team_id: row.try_get("teamId")?,
                    cost_group_rules: row.try_get("rules")?,
                }))
            }
        }
    }

    /// `checkFromCosts`: the budget's own scope, period and basis, read from ClickHouse;
    /// `None` when its account or cost group is gone, so it is not checked.
    async fn check_from_costs(
        &self,
        budget: &Budget,
        today: NaiveDate,
        basis: CostBasis,
    ) -> Result<Option<Check>, BudgetFailure> {
        let scope = budget.scope();
        let Some(scope_words) = self.scope_words(budget, scope).await? else {
            tracing::debug!(
                budget_id = %budget.id,
                "Cloud budget {}: its {} is gone, so it is not checked.",
                budget.id,
                if scope == BudgetScope::CostGroup { "cost group" } else { "account" }
            );
            return Ok(None);
        };
        // Node reads rules it cannot read as none (`readFilterRules`).
        let rules = if scope == BudgetScope::Filter {
            read_rules(budget.filter_rules.as_ref()).unwrap_or_default()
        } else {
            Vec::new()
        };
        let counted_rules = match scope {
            BudgetScope::Filter => budget.filter_rules.as_ref(),
            _ => scope_words.cost_group_rules.as_ref(),
        };
        let reader = self.costs_of(budget.project_id)?;
        let window = budget.check_window(today);
        let read = ScopeRead {
            scope,
            cloud_account_id: budget.cloud_account_id,
            cloud_cost_group_id: budget.cloud_cost_group_id,
            rules,
            facts: Facts::default(),
            currency: budget.currency(),
            basis,
            today,
        }
        .with_facts(&reader, checked_days(&window, today))
        .await?;
        let figures = read_figures(&reader, &read, &window, today).await?;
        let rule = budget.unusual_day_rule();
        let anomaly_days = if budget.alert_on_anomaly == Some(false) {
            Vec::new()
        } else {
            let totals = read
                .read_days_by_service(
                    &reader,
                    add_days(today, -(ANOMALY_DAYS_JUDGED + ANOMALY_BASELINE_DAYS)),
                    today,
                )
                .await?;
            scope_anomaly_days(&totals, rule.as_ref(), &scope_words.words, today)
        };
        let this_month = to_month(today);
        let described_window = DescribedWindow {
            noun: window.noun(),
            is_plan_month: window.is_plan_month,
            last_day: window.window.last_day,
            has_later_months: window.window.months.iter().any(|month| *month > this_month),
            year_amount: window.is_plan_month.then(|| budget.amount()),
            unusual_day_rule: rule,
            whole_name: Some(WHOLE_NAME),
        };
        Ok(Some(Check {
            spend: Spend {
                spent: figures.window.spent,
                projected: figures.window.projected,
                // Costs that could not be read are an error: no cost is a spend of nothing.
                accounts_counted: 1,
                accounts_in_other_currencies: 0,
                top_services: Vec::new(),
            },
            month_spent: figures.window.month_spent,
            month_projected: figures.window.month_projected,
            period_spent: figures.period.spent,
            period_projected: figures.period.projected,
            anomaly_days,
            scope: scope_words.words,
            costs: budget.counted_costs(basis, counted_rules),
            described_window: Some(described_window),
            read: Some(read),
            cost_group_team_id: scope_words.cost_group_team_id,
            basis,
            window,
        }))
    }

    /// `getPeople`: the people the budget names, the accepted members of the teams it names
    /// (its cost group's team too, unless it says not to), and of those, who may read it.
    async fn people(
        &self,
        budget: &Budget,
        cost_group_team_id: Option<Uuid>,
    ) -> Result<People, sqlx::Error> {
        let owner_user_ids = budget.notify_user_ids.clone();
        let mut owner_team_ids = budget.notify_team_ids.clone();
        if let Some(team) = cost_group_team_id {
            if budget.notify_cost_group_team != Some(false) && !owner_team_ids.contains(&team) {
                owner_team_ids.push(team);
            }
        }
        if owner_user_ids.is_empty() && owner_team_ids.is_empty() {
            return Ok(People {
                readers: Vec::new(),
                owner_user_ids,
                owner_team_ids,
            });
        }
        let people = super::notices::people(
            self.pool(),
            budget.project_id,
            &owner_user_ids,
            &owner_team_ids,
        )
        .await?;
        Ok(People {
            readers: who_can_read(self.pool(), budget.project_id, &people).await?,
            owner_user_ids,
            owner_team_ids,
        })
    }

    /// `raise`: the alert, or the one of its window and kind that is open; `None` when it was not
    /// raised.
    #[allow(clippy::too_many_arguments)]
    async fn raise(
        &self,
        budget: &Budget,
        check: &Check,
        amount: f64,
        currency: &str,
        alert: &AlertKind,
        window_key: &str,
        today: NaiveDate,
        people: &People,
    ) -> Result<Option<Uuid>, BudgetFailure> {
        let project_id = budget.project_id;
        let fingerprint = CLOUD_BUDGETS.fingerprint(budget.id, window_key, alert);
        if let Some(open) = keep_open(self.pool(), project_id, &fingerprint).await? {
            return Ok(Some(open));
        }
        let Some(severity_id) =
            severity_id(self.pool(), project_id, budget.alert_severity_id).await?
        else {
            tracing::error!(
                budget_id = %budget.id,
                "Cloud budget {}: the project has no alert severity, so its alert could not be raised.",
                budget.id
            );
            return Ok(None);
        };
        let words = self.describe(budget, check, amount, currency, alert, today);
        Ok(create_alert(
            self.deps,
            &NewAlert {
                project_id,
                title: words.title,
                description: words.description,
                root_cause: words.root_cause,
                severity_id,
                fingerprint,
                on_call_policy_ids: budget.on_call_policy_ids.clone(),
                owner_user_ids: people.owner_user_ids.clone(),
                owner_teams_ids: people.owner_team_ids.clone(),
                open_stack_cloud_ids: Vec::new(),
                label_ids: Vec::new(),
            },
        )
        .await?)
    }

    fn describe(
        &self,
        budget: &Budget,
        check: &Check,
        amount: f64,
        currency: &str,
        alert: &AlertKind,
        today: NaiveDate,
    ) -> AlertWords {
        describe(&DescribeInput {
            budget_name: budget.display_name(),
            scope: &check.scope,
            amount,
            currency,
            spend: &check.spend,
            alert,
            basis: Some(check.basis),
            today,
            window: check.described_window.as_ref(),
        })
    }

    /// `toNoticeFacts`: what the notice of `threshold` says of a budget that told `told` in its
    /// window.
    #[allow(clippy::too_many_arguments)]
    async fn notice_facts(
        &mut self,
        budget: &Budget,
        check: &Check,
        amount: f64,
        currency: &str,
        threshold: f64,
        today: NaiveDate,
        told: &AlertState,
    ) -> Result<NoticeFacts, sqlx::Error> {
        let words = self.describe(
            budget,
            check,
            amount,
            currency,
            &AlertKind::Threshold(threshold),
            today,
        );
        Ok(NoticeFacts {
            budget_id: budget.id,
            project_id: budget.project_id,
            budget_name: budget.display_name().to_string(),
            project_name: self.project_name(budget.project_id).await?,
            threshold: ou_model_hooks::js::to_string(&ou_model_hooks::js::number_value(threshold)),
            title: words.title,
            description: words.description,
            root_cause: words.root_cause,
            alerts: BudgetAlerts::of(&budget.thresholds(), budget.alerts_on_projection(), told),
            budget_link: budget_link(&self.deps.public_base_url(), budget.project_id, budget.id),
        })
    }

    /// `readNoticeFacts`: what a notice a stopped run left says, from what the budget's last
    /// check wrote; `None` when the budget is gone or turned off.
    async fn read_notice_facts(
        &mut self,
        budget_id: Uuid,
        threshold: f64,
    ) -> Result<Option<NoticeFacts>, BudgetFailure> {
        let Some(budget) = self.budget(budget_id).await? else {
            return Ok(None);
        };
        if !budget.is_enabled {
            return Ok(None);
        }
        let today = Utc::now().date_naive();
        let window = budget.check_window(today);
        let scope = budget.scope();
        let scope_words = self.scope_words(&budget, scope).await?;
        let is_month = window.is_plan_month || window.window.months.len() == 1;
        let this_month = to_month(today);
        let basis = self.basis_of(&budget).await?;
        let number = |value: Option<f64>| value.filter(|v| v.is_finite()).unwrap_or(0.0);
        let check = Check {
            spend: Spend {
                spent: number(if is_month {
                    budget.spent_this_month
                } else {
                    budget.spent_this_period
                }),
                projected: number(if is_month {
                    budget.projected_this_month
                } else {
                    budget.projected_this_period
                }),
                accounts_counted: 1,
                accounts_in_other_currencies: 0,
                top_services: Vec::new(),
            },
            month_spent: number(budget.spent_this_month),
            month_projected: number(budget.projected_this_month),
            period_spent: number(budget.spent_this_period),
            period_projected: number(budget.projected_this_period),
            anomaly_days: Vec::new(),
            scope: scope_words
                .map(|words| words.words)
                .unwrap_or_else(|| "the costs it counts".to_string()),
            costs: Value::Null,
            described_window: Some(DescribedWindow {
                noun: window.noun(),
                is_plan_month: window.is_plan_month,
                last_day: window.window.last_day,
                has_later_months: window.window.months.iter().any(|month| *month > this_month),
                year_amount: window.is_plan_month.then(|| budget.amount()),
                unusual_day_rule: None,
                whole_name: None,
            }),
            read: None,
            cost_group_team_id: None,
            basis,
            window: window.clone(),
        };
        let told = self.told_in(&budget, &window.window.key, today).await?;
        let (amount, currency) = (window.amount, budget.currency());
        let facts = self
            .notice_facts(&budget, &check, amount, &currency, threshold, today, &told)
            .await?;
        Ok(Some(facts))
    }

    /// What the budget told in the window called `window_key`. A run that stopped may have raised
    /// the alert that it is on course to be passed, and not written that down.
    async fn told_in(
        &self,
        budget: &Budget,
        window_key: &str,
        today: NaiveDate,
    ) -> Result<AlertState, DbError> {
        let mut told = AlertState::read(budget.alert_state.as_ref())
            .filter(|told| told.month == window_key)
            .unwrap_or_else(|| AlertState::starting(window_key, None, today));
        if !told.projection {
            let alert = CLOUD_BUDGETS.fingerprint(budget.id, window_key, &AlertKind::Projection);
            let open = open_alert(self.pool(), budget.project_id, &alert).await?;
            told.projection = open.is_some();
        }
        Ok(told)
    }

    /// `CloudBudgetNotices.resume`: the notices a stopped run left to be told, told. Never
    /// fails: what goes wrong is logged, and a later run tries again.
    pub async fn resume_notices(&mut self) -> u64 {
        let now = Utc::now();
        let left = match find_left_part_way(self.pool(), now).await {
            Ok(left) => left,
            Err(err) => {
                tracing::error!(
                    error = %err,
                    "Could not read the owners a stopped run of CloudBudgetThresholdPassed left to be told"
                );
                return 0;
            }
        };
        let mut told = 0;
        for notice in left {
            match self.resume_one(&notice, now).await {
                Ok(count) => told += count,
                Err(err) => {
                    tracing::error!(
                        budget_id = %notice.budget_id,
                        error = %err,
                        "Telling the owners a stopped run left to be told of CloudBudgetThresholdPassed {} failed. A later run tries again.",
                        notice.budget_id
                    );
                    one_failed("notices to owners", &err);
                }
            }
        }
        told
    }

    async fn resume_one(
        &mut self,
        notice: &super::notices::LeftPartWay,
        now: DateTime<Utc>,
    ) -> Result<u64, BudgetFailure> {
        let delivery: Delivery = take_up(self.pool(), notice, now).await?;
        if delivery.to_tell.is_empty() {
            return Ok(0);
        }
        let threshold = threshold_of_occurrence(notice.occurrence);
        match self.read_notice_facts(notice.budget_id, threshold).await? {
            Some(facts) => Ok(tell(self.deps, &delivery, &facts).await),
            None => {
                give_up(
                    self.pool(),
                    &delivery,
                    "the budget is gone, or turned off",
                    now,
                )
                .await?;
                Ok(0)
            }
        }
    }

    /// `evaluate`: one budget checked - `false` when it was not, its account or cost group
    /// being gone.
    pub async fn evaluate(&mut self, budget: &Budget) -> Result<bool, BudgetFailure> {
        let now = Utc::now();
        let today = now.date_naive();
        let basis = self.basis_of(budget).await?;
        let check = if budget.is_summary_budget() {
            Some(self.check_from_summaries(budget, today, basis).await?)
        } else {
            self.check_from_costs(budget, today, basis).await?
        };
        let Some(mut check) = check else {
            return Ok(false);
        };
        let currency = budget.currency();
        let amount = check.window.amount;
        // What one that is off told is forgotten where its alerts are resolved.
        let previous = AlertState::read(budget.alert_state.as_ref()).filter(|_| budget.is_enabled);
        let input = DecideInput {
            amount,
            thresholds: &budget.thresholds(),
            alert_on_projection: budget.alerts_on_projection(),
            alert_on_anomaly: budget.alert_on_anomaly != Some(false),
            anomaly_days: &check.anomaly_days,
            costs: &check.costs,
            spend: &check.spend,
            state: previous.as_ref(),
            today,
            window_key: &check.window.window.key,
        };
        let mut decision = CLOUD_BUDGETS
            .decide(self.deps, budget.project_id, budget.id, input)
            .await?;
        let previous_key = previous
            .as_ref()
            .map(|state| state.month.clone())
            .unwrap_or_default();
        let is_over = window_is_over(&previous_key);
        let over: Vec<OverAlert> = decision
            .resolve_alert_ids
            .iter()
            .filter_map(|alert_id| OverAlert::named(budget.project_id, alert_id, is_over))
            .collect();
        let mut planned: Vec<(Delivery, f64)> = Vec::new();
        if !decision.raise.is_empty() && budget.is_enabled {
            let people = self.people(budget, check.cost_group_team_id).await?;
            let raises_more_than_days = decision
                .raise
                .iter()
                .any(|alert| !matches!(alert, AlertKind::Anomaly(_)));
            if raises_more_than_days {
                if let Some(read) = &check.read {
                    check.spend.top_services = read
                        .read_top_services(
                            &self.costs_of(budget.project_id)?,
                            check.window.window.start,
                            today,
                            ALERT_SERVICES,
                        )
                        .await?;
                }
            }
            for alert in decision.raise.clone() {
                if let AlertKind::Threshold(threshold) = alert {
                    if is_notice_only(threshold, !people.readers.is_empty()) {
                        let delivery = plan(
                            self.pool(),
                            budget.project_id,
                            budget.id,
                            &decision.state.month,
                            threshold,
                            &people.readers,
                            now,
                        )
                        .await;
                        planned.push((delivery, threshold));
                        continue;
                    }
                }
                let raised = self
                    .raise(
                        budget,
                        &check,
                        amount,
                        &currency,
                        &alert,
                        &decision.state.month,
                        today,
                        &people,
                    )
                    .await?;
                match raised {
                    Some(alert_id) => decision.state.alert_ids.push(alert_id.to_string()),
                    None => decision.not_raised(&alert),
                }
            }
        }
        // Once the check raised its alerts, as a notice says whether one was.
        let mut notices: Vec<(Delivery, NoticeFacts)> = Vec::with_capacity(planned.len());
        for (delivery, threshold) in planned {
            let told = &decision.state;
            let facts = self
                .notice_facts(budget, &check, amount, &currency, threshold, today, told)
                .await?;
            notices.push((delivery, facts));
        }
        let write = sqlx::query(
            r#"UPDATE "CloudBudget"
               SET "spentThisMonth" = $2::float8::numeric,
                   "projectedThisMonth" = $3::float8::numeric,
                   "spentThisPeriod" = $4::float8::numeric,
                   "projectedThisPeriod" = $5::float8::numeric,
                   "lastCheckedAt" = $6,
                   "alertState" = COALESCE($7, "alertState"),
                   "updatedAt" = NOW(),
                   "version" = "version" + 1
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(budget.id)
        .bind(check.month_spent)
        .bind(check.month_projected)
        .bind(check.period_spent)
        .bind(check.period_projected)
        .bind(now)
        .bind(budget.is_enabled.then(|| decision.state.to_json()));
        write_and_resolve(self.deps, write, &over).await?;
        for (delivery, facts) in &notices {
            tell(self.deps, delivery, facts).await;
        }
        Ok(true)
    }
}

/// What the alerts of the window called `key` are resolved with once it is over (`resolveAlert`).
fn window_is_over(key: &str) -> &'static str {
    if key.ends_with("/3") {
        "Resolved by OneUptime: the quarter this cloud budget alert was raised in is over."
    } else if key.ends_with("/12") {
        "Resolved by OneUptime: the year this cloud budget alert was raised in is over."
    } else {
        "Resolved by OneUptime: the month this cloud budget alert was raised in is over."
    }
}

/// What a run did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunReport {
    /// The budgets checked and written.
    pub checked: u64,
    /// The budgets not checked: their account or cost group is gone.
    pub not_checked: u64,
    /// The budgets the run had no time left for.
    pub left_for_later: u64,
    /// The budgets that could not be checked, each with why; none of them was written.
    pub failed: Vec<(Uuid, BudgetFailure)>,
}

/// `evaluateAll`: the notices a stopped run left and the alerts of budgets that are not checked
/// any more, then each enabled budget, from just after the one the last run started last, until
/// `deadline` passes (`JobRotation`).
pub async fn evaluate_all(
    deps: &ExecutorDeps,
    ctx: &WorkerJobContext,
) -> Result<RunReport, sqlx::Error> {
    let mut evaluator = Evaluator::new(deps);
    evaluator.resume_notices().await;
    CLOUD_BUDGETS.resolve_unchecked_alerts(deps, None).await;
    let budgets = evaluator.enabled_budgets().await?;
    let cursor = if budgets.is_empty() {
        None
    } else {
        read_cursor(deps.cache.as_ref(), EVALUATE_BUDGETS_JOB).await
    };
    let budgets = order_for_rotation(
        budgets,
        |budget| Some(budget.id.to_string()),
        cursor.as_deref(),
    );
    let mut rotation = RotationRun::new(deps.cache.as_ref(), EVALUATE_BUDGETS_JOB);
    let mut report = RunReport::default();
    for (index, (key, budget)) in budgets.iter().enumerate() {
        if !rotation.begin(key, &ctx.deadline).await {
            report.left_for_later = (budgets.len() - index) as u64;
            break;
        }
        match evaluator.evaluate(budget).await {
            Ok(true) => report.checked += 1,
            Ok(false) => report.not_checked += 1,
            Err(failure) => {
                tracing::error!(
                    budget_id = %budget.id,
                    "Cloud budget {} could not be checked: {failure}",
                    budget.id
                );
                report.failed.push((budget.id, failure));
            }
        }
    }
    rotation.finish(budgets.len());
    Ok(report)
}

/// `evaluateProject`: every enabled budget of a project, after its accounts' costs are read. A
/// budget that cannot be checked is logged and left as its last check left it; the others are
/// checked. How many budgets there were.
pub async fn evaluate_project(deps: &ExecutorDeps, project_id: Uuid) -> Result<usize, sqlx::Error> {
    let mut evaluator = Evaluator::new(deps);
    let budgets = evaluator.project_budgets(project_id).await?;
    for budget in &budgets {
        if let Err(failure) = evaluator.evaluate(budget).await {
            tracing::error!(
                budget_id = %budget.id,
                "Cloud budget {} could not be checked: {failure}",
                budget.id
            );
        }
    }
    Ok(budgets.len())
}

/// The run's outcome: failed, naming each budget that could not be checked.
pub fn run_result(report: &RunReport) -> Result<JobExecutionResult, HandlerError> {
    let summary = format!(
        "Checked {} cloud budget(s); {} not checked as their account or cost group is gone; {} left for the next run.",
        report.checked, report.not_checked, report.left_for_later
    );
    if report.failed.is_empty() {
        return Ok(JobExecutionResult {
            records_processed: report.checked,
            summary,
        });
    }
    let failures: Vec<String> = report
        .failed
        .iter()
        .map(|(id, failure)| format!("{id}: {failure}"))
        .collect();
    Err(HandlerError::Failed(format!(
        "{} cloud budget(s) could not be checked, and were left as their last check left them. {summary} {}",
        report.failed.len(),
        failures.join(" ")
    )))
}

#[derive(Debug)]
struct EvaluateBudgetsExecutor {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for EvaluateBudgetsExecutor {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        // A budget just saved, queued by its hook: only it is checked.
        if let Some(budget_id) = queued_budget(&ctx.payload) {
            return evaluate_budget_by_id(&self.deps, budget_id).await;
        }
        let report = evaluate_all(&self.deps, ctx).await.map_err(|err| {
            HandlerError::failed_because(
                format!("The cloud budgets could not be read: {err}"),
                &err,
            )
        })?;
        run_result(&report)
    }
}

/// The budget a queued run names (`evaluateSoon`): `data.cloudBudgetId`.
fn queued_budget(payload: &serde_json::Value) -> Option<Uuid> {
    let data = payload.get("data").unwrap_or(payload);
    data.get("cloudBudgetId")
        .and_then(serde_json::Value::as_str)
        .and_then(|id| Uuid::parse_str(id.trim()).ok())
}

/// `evaluateBudgetById`: one budget, right after it was saved - compared with what its scope
/// costs, its alerts raised and resolved as the hourly check would - or right after it was deleted.
pub async fn evaluate_budget_by_id(
    deps: &ExecutorDeps,
    budget_id: Uuid,
) -> Result<JobExecutionResult, HandlerError> {
    let mut evaluator = Evaluator::new(deps);
    let budget = evaluator.budget(budget_id).await.map_err(|err| {
        HandlerError::failed_because(
            format!("Cloud budget {budget_id} could not be read: {err}"),
            &err,
        )
    })?;
    let is_gone_or_off = budget.as_ref().is_none_or(|budget| !budget.is_enabled);
    if is_gone_or_off {
        CLOUD_BUDGETS
            .resolve_unchecked_alerts(deps, Some(budget_id))
            .await;
    }
    let Some(budget) = budget else {
        return Ok(JobExecutionResult {
            records_processed: 0,
            summary: format!("Cloud budget {budget_id} is gone: nothing was checked."),
        });
    };
    match evaluator.evaluate(&budget).await {
        Ok(_) => Ok(JobExecutionResult {
            records_processed: 1,
            summary: format!("Checked cloud budget {budget_id} after it was saved."),
        }),
        Err(failure) => Err(HandlerError::failed_because(
            format!("Cloud budget {budget_id} could not be checked: {failure}"),
            &failure,
        )),
    }
}

/// Puts `Cloud:EvaluateCloudBudgets` on the worker's executors.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    registry.register_job(
        EVALUATE_BUDGETS_JOB,
        Arc::new(EvaluateBudgetsExecutor { deps: deps.clone() }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud_budgets::costs::CostAnomaly;
    use chrono::Duration;
    use ou_cache::LocalCacheBackend;
    use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
    use ou_workers::catalog::find_job_spec;
    use ou_workers::execution::JobDeadline;
    use ou_workers::queues::QueueName;
    use std::collections::BTreeMap;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn day(text: &str) -> Result<NaiveDate, Box<dyn std::error::Error>> {
        from_day(text).ok_or_else(|| format!("not a day: {text}").into())
    }

    #[test]
    fn an_account_reads_as_node_names_it() {
        assert_eq!(
            account_scope(Some("web"), Some("aws"), Some("123456789012")),
            "the web account (AWS 123456789012)"
        );
        assert_eq!(
            account_scope(Some(""), Some("gcp"), Some("my-project")),
            "the my-project account (Google Cloud my-project)"
        );
        assert_eq!(
            account_scope(Some("x"), Some("oracle"), Some("1")),
            "the x account (oracle 1)"
        );
    }

    #[test]
    fn a_summary_budget_is_of_accounts_for_a_month_without_its_own_rule() {
        let mut budget = Budget {
            scope: Some("allAccounts".to_string()),
            period: Some("month".to_string()),
            ..Budget::default()
        };
        assert!(budget.is_summary_budget());
        budget.unusual_day_threshold = Some(50.0);
        assert!(!budget.is_summary_budget());
        budget.unusual_day_threshold = None;
        budget.period = Some("quarter".to_string());
        assert!(!budget.is_summary_budget());
        budget.period = Some("month".to_string());
        budget.scope = Some("filter".to_string());
        assert!(!budget.is_summary_budget());
    }

    #[test]
    fn the_days_read_hold_the_week_before_today() -> TestResult {
        assert_eq!(
            days_window(day("2026-11-03")?),
            (day("2026-10-26")?, day("2026-11-03")?)
        );
        assert_eq!(
            days_window(day("2026-11-20")?),
            (day("2026-11-01")?, day("2026-11-20")?)
        );
        Ok(())
    }

    #[test]
    fn a_scopes_own_rule_starts_an_unusual_day_once() -> TestResult {
        let mut totals: DailyServiceTotals = BTreeMap::new();
        let today = day("2026-11-20")?;
        for back in 1..=27 {
            let date = to_day(add_days(today, -back));
            let amount = if back <= 2 { 500.0 } else { 100.0 };
            totals.insert(date, BTreeMap::from([("Amazon EC2".to_string(), amount)]));
        }
        let rule = read_unusual_day_rule(Some(100.0), Some("amount")).ok_or("rule")?;
        let days = scope_anomaly_days(&totals, Some(&rule), "the costs its filter counts", today);
        assert_eq!(days.len(), 1);
        assert_eq!(days.first().map(|d| d.day.as_str()), Some("2026-11-18"));
        assert_eq!(
            days.first().map(|d| d.account_row_id.as_str()),
            Some(SCOPE_ANOMALY_ROW)
        );
        let first: Option<&CostAnomaly> = days.first().and_then(|d| d.anomalies.first());
        assert_eq!(first.map(|a| a.service.as_str()), Some(""));
        Ok(())
    }

    #[test]
    fn a_run_that_could_not_check_a_budget_fails_naming_it() -> TestResult {
        let report = RunReport {
            checked: 2,
            not_checked: 0,
            left_for_later: 0,
            failed: vec![(
                Uuid::nil(),
                BudgetFailure::CostRead("The budget's costs could not be read: down".to_string()),
            )],
        };
        let Err(HandlerError::Failed(message)) = run_result(&report) else {
            return Err("a run that could not check a budget succeeded".into());
        };
        assert_eq!(
            message,
            "1 cloud budget(s) could not be checked, and were left as their last check left them. \
             Checked 2 cloud budget(s); 0 not checked as their account or cost group is gone; \
             0 left for the next run. \
             00000000-0000-0000-0000-000000000000: The budget's costs could not be read: down"
        );
        assert!(run_result(&RunReport::default()).is_ok());
        Ok(())
    }

    #[test]
    fn coverage_push_budget_failure_and_helpers() -> TestResult {
        let f_cost = BudgetFailure::from(AnalyticsApiError::BadData("bad".to_string()));
        assert!(f_cost.to_string().contains("bad"));
        let f_sql = BudgetFailure::from(sqlx::Error::RowNotFound);
        assert!(f_sql.to_string().contains("database"));
        let f_db = BudgetFailure::from(DbError::Database("boom".to_string()));
        assert!(f_db.to_string().contains("boom"));

        let id = Uuid::new_v4();
        assert_eq!(
            queued_budget(&json!({"data": {"cloudBudgetId": id.to_string()}})),
            Some(id)
        );
        assert_eq!(
            queued_budget(&json!({"cloudBudgetId": format!("  {id}  ")})),
            Some(id)
        );
        assert_eq!(queued_budget(&json!({"cloudBudgetId": "not-a-uuid"})), None);
        assert_eq!(queued_budget(&json!({})), None);

        assert_eq!(provider_label("aws"), "AWS");
        assert_eq!(provider_label("gcp"), "Google Cloud");
        assert_eq!(provider_label("azure"), "Azure");
        assert_eq!(provider_label("custom"), "custom");

        // scope_anomaly_days without custom rule
        let today = day("2026-11-20")?;
        let mut totals: DailyServiceTotals = BTreeMap::new();
        for back in 1..=28 {
            let date = to_day(add_days(today, -back));
            let amount = if back == 2 { 800.0 } else { 50.0 };
            totals.insert(date, BTreeMap::from([("Amazon EC2".to_string(), amount)]));
        }
        let days = scope_anomaly_days(&totals, None, "every account", today);
        assert!(!days.is_empty());

        let w = Budget {
            period: Some("year".to_string()),
            monthly_amount: Some(1200.0),
            ..Budget::default()
        }
        .check_window(today);
        let cw = checked_days(&w, today);
        assert!(cw.start <= today);
        Ok(())
    }

    #[tokio::test]
    async fn coverage_push_evaluator_pg_and_executor_paths() -> TestResult {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        ou_jobs::PgJobQueue::new(pool.clone())
            .ensure_schema()
            .await?;
        let mut cfg = PgServiceConfig::default();
        let hook_deps = ou_model_hooks::ModelHookDeps::default().with_postgres(pool.clone());
        ou_model_hooks::register_model_hooks(&mut cfg.hooks, &hook_deps)?;
        ou_domain_incidents::hooks::register_model_hooks(
            &mut cfg.hooks,
            &ou_domain_incidents::hooks::IncidentsHookDeps::default().with_postgres(pool.clone()),
        )?;
        let service = PgService::new(Arc::new(SqlxPgExecutor::new(pool.clone(), None)), cfg);
        let deps = ExecutorDeps::new(
            pool.clone(),
            Arc::new(service),
            Arc::new(LocalCacheBackend::new(64)),
        );

        let project_id = Uuid::new_v4();
        let user_id = Uuid::new_v4();
        let team_id = Uuid::new_v4();
        let severity_id = Uuid::new_v4();
        let created_state_id = Uuid::new_v4();
        let resolved_state_id = Uuid::new_v4();
        let account_id = Uuid::new_v4();
        let view_id = Uuid::new_v4();
        let group_id = Uuid::new_v4();
        let budget_summary_id = Uuid::new_v4();
        let budget_missing_acc_id = Uuid::new_v4();
        let budget_cost_group_id = Uuid::new_v4();
        let budget_disabled_id = Uuid::new_v4();

        sqlx::query(r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'BudgetProj', $2, 1)"#)
            .bind(project_id)
            .bind(format!("budget-proj-{project_id}"))
            .execute(&pool)
            .await?;
        sqlx::query(r#"INSERT INTO "User" ("_id", "email", "name", "slug", "version") VALUES ($1, $2, 'Alice', $3, 1)"#)
            .bind(user_id)
            .bind(format!("alice-{user_id}@example.com"))
            .bind(format!("alice-{user_id}"))
            .execute(&pool)
            .await?;
        sqlx::query(r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version") VALUES ($1, $2, 'FinOps', $3, 1)"#)
            .bind(team_id)
            .bind(project_id)
            .bind(format!("finops-{team_id}"))
            .execute(&pool)
            .await?;
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "version")
               VALUES ($1, $2, $3, $4, TRUE, 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(team_id)
        .bind(user_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamPermission" ("_id", "projectId", "teamId", "permission", "version")
               VALUES ($1, $2, $3, 'ProjectOwner', 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(team_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "AlertSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version")
               VALUES ($1, $2, 'High', $3, '#ff0000', 1, 1)"#,
        )
        .bind(severity_id)
        .bind(project_id)
        .bind(format!("high-{severity_id}"))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "AlertState" ("_id", "projectId", "name", "color", "order", "isCreatedState", "isResolvedState", "version")
               VALUES ($1, $2, 'Created', '#ff0000', 1, TRUE, FALSE, 1),
                      ($3, $2, 'Resolved', '#00ff00', 2, FALSE, TRUE, 1)"#,
        )
        .bind(created_state_id)
        .bind(project_id)
        .bind(resolved_state_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "CloudCostSetting" ("_id", "projectId", "costBasis", "version")
               VALUES ($1, $2, 'amortized', 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .execute(&pool)
        .await?;

        let today = Utc::now().date_naive();
        let this_month = to_month(today);
        let cost_summary = json!({
            "state": "reading",
            "currency": "USD",
            "month": this_month,
            "currentMonthCost": 1200.0,
            "projectedMonthCost": 1500.0,
            "bases": {
                "amortized": {
                    "currentMonthCost": 1200.0,
                    "projectedMonthCost": 1500.0
                }
            },
            "topServices": [{"service": "Amazon EC2", "cost": 900.0}]
        });
        sqlx::query(
            r#"INSERT INTO "CloudAccount" ("_id", "projectId", "name", "provider", "accountId", "costSummary", "version")
               VALUES ($1, $2, 'ProdAWS', 'aws', '123456789012', $3, 1)"#,
        )
        .bind(account_id)
        .bind(project_id)
        .bind(&cost_summary)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "CloudCostView" ("_id", "projectId", "name", "version")
               VALUES ($1, $2, 'MainView', 1)"#,
        )
        .bind(view_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "CloudCostGroup" ("_id", "projectId", "cloudCostViewId", "name", "order", "teamId", "version")
               VALUES ($1, $2, $3, 'Platform', 1, $4, 1)"#,
        )
        .bind(group_id)
        .bind(project_id)
        .bind(view_id)
        .bind(team_id)
        .execute(&pool)
        .await?;

        // 1. Summary budget (month, allAccounts) with alertState from a prior quarter, whose alert is over
        let old_alert_id = Uuid::new_v4();
        let prev_state = json!({
            "month": "2025-01/3",
            "thresholds": [],
            "projectedAlerted": false,
            "anomalyKeys": [],
            "alertIds": [old_alert_id.to_string(), "not-a-uuid"]
        });
        sqlx::query(
            r#"INSERT INTO "CloudBudget" ("_id", "projectId", "name", "isEnabled", "scope", "monthlyAmount", "currency", "period", "alertThresholds", "alertOnProjection", "alertOnAnomaly", "alertSeverityId", "alertState", "version")
               VALUES ($1, $2, 'SummaryBudget', TRUE, 'allAccounts', 1000, 'USD', 'month', '80,100', TRUE, TRUE, $3, $4, 1)"#,
        )
        .bind(budget_summary_id)
        .bind(project_id)
        .bind(severity_id)
        .bind(&prev_state)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "CloudBudgetNotifyUser" ("cloudBudgetId", "userId") VALUES ($1, $2)"#,
        )
        .bind(budget_summary_id)
        .bind(user_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "CloudBudgetNotifyTeam" ("cloudBudgetId", "teamId") VALUES ($1, $2)"#,
        )
        .bind(budget_summary_id)
        .bind(team_id)
        .execute(&pool)
        .await?;

        // 2. Non-summary budget whose account is missing -> check_from_costs returns Ok(None) -> not_checked
        sqlx::query(
            r#"INSERT INTO "CloudBudget" ("_id", "projectId", "name", "isEnabled", "scope", "monthlyAmount", "currency", "period", "version")
               VALUES ($1, $2, 'MissingAccBudget', TRUE, 'account', 500, 'USD', 'quarter', 1)"#,
        )
        .bind(budget_missing_acc_id)
        .bind(project_id)
        .execute(&pool)
        .await?;

        // 3. CostGroup budget with real cost group -> fails with CostRead (no ClickHouse)
        sqlx::query(
            r#"INSERT INTO "CloudBudget" ("_id", "projectId", "name", "isEnabled", "scope", "cloudCostGroupId", "monthlyAmount", "currency", "period", "version")
               VALUES ($1, $2, 'CostGroupBudget', TRUE, 'costGroup', $3, 500, 'USD', 'month', 1)"#,
        )
        .bind(budget_cost_group_id)
        .bind(project_id)
        .bind(group_id)
        .execute(&pool)
        .await?;

        // 4. Disabled budget (for read_notice_facts returning None & give_up in resume_notices)
        sqlx::query(
            r#"INSERT INTO "CloudBudget" ("_id", "projectId", "name", "isEnabled", "scope", "monthlyAmount", "currency", "period", "version")
               VALUES ($1, $2, 'DisabledBudget', FALSE, 'filter', 500, 'USD', 'month', 1)"#,
        )
        .bind(budget_disabled_id)
        .bind(project_id)
        .execute(&pool)
        .await?;

        // Queue stale notices (> 2 min old) for resume_notices: one enabled, one disabled
        let old_now = Utc::now() - Duration::minutes(10);
        let _ = plan(
            &pool,
            project_id,
            budget_summary_id,
            &this_month,
            80.0,
            &[user_id],
            old_now,
        )
        .await;
        let _ = plan(
            &pool,
            project_id,
            budget_disabled_id,
            &this_month,
            80.0,
            &[user_id],
            old_now,
        )
        .await;

        let mut evaluator = Evaluator::new(&deps);
        assert!(evaluator
            .read_notice_facts(Uuid::new_v4(), 80.0)
            .await
            .is_ok_and(|r| r.is_none()));
        assert!(evaluator
            .read_notice_facts(budget_disabled_id, 80.0)
            .await
            .is_ok_and(|r| r.is_none()));
        assert!(evaluator
            .read_notice_facts(budget_summary_id, 80.0)
            .await
            .is_ok_and(|r| r.is_some()));
        let _ = evaluator.resume_notices().await;

        for (key, noun) in [
            ("2025-01/3", "quarter"),
            ("2025-01/12", "year"),
            ("2025-01", "month"),
        ] {
            let words = format!("the {noun} this cloud budget alert was raised in is over");
            assert!(window_is_over(key).contains(&words), "{key}");
        }

        // scope_words branches: AllAccounts, Filter, Account (missing row & present row), CostGroup (missing id & missing row)
        let b_acc_present = Budget {
            id: Uuid::new_v4(),
            project_id,
            scope: Some("account".to_string()),
            cloud_account_id: Some(account_id),
            ..Budget::default()
        };
        assert!(evaluator
            .scope_words(&b_acc_present, BudgetScope::Account)
            .await?
            .is_some());
        let b_acc_gone = Budget {
            cloud_account_id: Some(Uuid::new_v4()),
            ..b_acc_present.clone()
        };
        assert!(evaluator
            .scope_words(&b_acc_gone, BudgetScope::Account)
            .await?
            .is_none());
        let b_cg_none = Budget {
            project_id,
            scope: Some("costGroup".to_string()),
            cloud_cost_group_id: None,
            ..Budget::default()
        };
        assert!(evaluator
            .scope_words(&b_cg_none, BudgetScope::CostGroup)
            .await?
            .is_none());
        let b_cg_gone = Budget {
            cloud_cost_group_id: Some(Uuid::new_v4()),
            ..b_cg_none.clone()
        };
        assert!(evaluator
            .scope_words(&b_cg_gone, BudgetScope::CostGroup)
            .await?
            .is_none());
        assert!(evaluator
            .scope_words(&b_cg_none, BudgetScope::AllAccounts)
            .await?
            .is_some());
        assert!(evaluator
            .scope_words(&b_cg_none, BudgetScope::Filter)
            .await?
            .is_some());
        let _ = evaluator.people(&b_cg_none, Some(team_id)).await?;

        // evaluate_budget_by_id: missing, summary (succeeds), cost_group (fails CostRead)
        let missing_res = evaluate_budget_by_id(&deps, Uuid::new_v4()).await;
        assert!(missing_res.is_ok());
        let summary_res = evaluate_budget_by_id(&deps, budget_summary_id).await;
        assert!(summary_res.is_ok());
        let fail_res = evaluate_budget_by_id(&deps, budget_cost_group_id).await;
        assert!(fail_res.is_err());

        // evaluate_project exercises all enabled budgets of the project
        let count = evaluate_project(&deps, project_id).await?;
        assert_eq!(count, 3);

        // evaluate_all with active deadline + past deadline (left_for_later)
        let ctx_ok = WorkerJobContext::new(
            EVALUATE_BUDGETS_JOB,
            QueueName::Worker,
            json!({}),
            JobDeadline::with_timeout(std::time::Duration::from_secs(60)),
        );
        let report = evaluate_all(&deps, &ctx_ok).await?;
        assert!(report.checked >= 1);
        assert!(report.not_checked >= 1);
        assert!(!report.failed.is_empty());

        let exp_deadline = JobDeadline::with_timeout(std::time::Duration::from_secs(1));
        exp_deadline.end(ou_workers::execution::DeadlineReason::Timeout(
            "expired".to_string(),
        ));
        let ctx_expired = WorkerJobContext::new(
            EVALUATE_BUDGETS_JOB,
            QueueName::Worker,
            json!({}),
            exp_deadline,
        );
        let exp_report = evaluate_all(&deps, &ctx_expired).await?;
        assert!(exp_report.left_for_later >= 1);

        // Executor + register_executors
        let mut reg = DomainExecutorRegistry::ported_only();
        register_executors(&mut reg, &deps);
        let exec = EvaluateBudgetsExecutor { deps: deps.clone() };
        let spec = find_job_spec(EVALUATE_BUDGETS_JOB, false).ok_or("spec")?;
        let q_ctx = WorkerJobContext::new(
            EVALUATE_BUDGETS_JOB,
            QueueName::Worker,
            json!({"data": {"cloudBudgetId": budget_summary_id.to_string()}}),
            JobDeadline::with_timeout(std::time::Duration::from_secs(60)),
        );
        assert!(exec.execute(spec, &q_ctx).await.is_ok());
        assert!(exec.execute(spec, &ctx_ok).await.is_err());
        Ok(())
    }
}
