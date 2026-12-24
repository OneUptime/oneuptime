//! What a scheduled cost report says, read as its reader may read it
//! (`CloudCostReportBuilder`): worked out for the props of whoever it goes
//! to, so it never holds more than they may read.
//!
//! Every figure is the Costs page's own - the breakdown by service against
//! the period before, in the report's currency and on its cost basis, over
//! the report's days - and the report adds the services that rose and fell
//! the most, the budgets for what it is of (as their own pages say them on
//! the report's last day), the period's unusual days against the 14 days
//! before each, the largest savings waiting and how much of the spend
//! commitments cover.
//!
//! A report of a cost view says what each of its groups is charged and what
//! none takes, beside the services; a cost group's section, what the group
//! is charged - its share of shared costs included - against the period
//! before, its services that moved the most, its budgets and its unusual
//! days. Both are read through the view's allocation, as their pages are.

use super::figures::{
    coverage_percent, day_anomalies, read_savings_summary, saving_action_text, total_commitments,
    total_savings, utilization_percent, DailyServiceTotals, ANOMALY_BASELINE_DAYS,
};
use crate::cloud_budgets::budget::BudgetScope;
use crate::cloud_budgets::stored::{spent_of, StoredBudget, SPEND_SELECT};
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_analytics_api::cloud_cost::accounts::{
    accounts_currency, read_cost_accounts, refused_by_store, CostAccount,
};
use ou_analytics_api::cloud_cost::allocation::split::Interval;
use ou_analytics_api::cloud_cost::allocation::{
    AllocationReader, AllocationRequest, Extras, GroupAllocation,
};
use ou_analytics_api::cloud_cost::breakdown::{
    compare, group_comparison, movers, read_comparison, Breakdown, ComparedShare, Comparison,
    Dimension, Share,
};
use ou_analytics_api::cloud_cost::csv::{allocation_csv, comparison_csv, CsvContext, FileName};
use ou_analytics_api::cloud_cost::days::{
    day_start, previous_window, report_window, CostWindow, ReportPeriod,
};
use ou_analytics_api::cloud_cost::numbers::locale_compare;
use ou_analytics_api::cloud_cost::reader::{
    caller_reading_as, project_cost_basis, Basis, CloudCostReader, CostScope,
};
use ou_analytics_api::cloud_cost::summary::{is_converted, CostState};
use ou_analytics_api::AnalyticsApiError;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{InteractionProps, PgRow, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_schema_ir::find_pg_table;
use ou_wire::LIMIT_PER_PROJECT;
use serde::Serialize;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// The most services a report lists as rising or falling (`CLOUD_COST_REPORT_MOVERS`).
pub const REPORT_MOVERS: usize = 5;
/// The most unusual days a report lists (`CLOUD_COST_REPORT_UNUSUAL_DAYS`).
pub const REPORT_UNUSUAL_DAYS: usize = 5;
/// The most savings a report lists (`CLOUD_COST_REPORT_SAVINGS`).
pub const REPORT_SAVINGS: u32 = 5;
/// The most groups of a cost view a report lists (`CLOUD_COST_REPORT_GROUPS`).
pub const REPORT_GROUPS: usize = 15;
/// The most budgets a report lists.
const REPORT_BUDGETS: usize = 10;

/// What a report holds of the report row (`REPORT_SELECT`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StoredReport {
    /// Its ID.
    pub id: String,
    /// Its project.
    pub project_id: String,
    /// Its name: its emails' subject.
    pub name: String,
    /// Whether it goes out.
    pub is_enabled: bool,
    /// What it is of.
    pub scope: Option<String>,
    /// The account, for a report of one.
    pub cloud_account_id: Option<String>,
    /// The view, for a report of one.
    pub cloud_cost_view_id: Option<String>,
    /// The group, for a report of one.
    pub cloud_cost_group_id: Option<String>,
    /// LastWeek, LastMonth or MonthToDate.
    pub period: Option<String>,
    /// billed, amortized or net; the project's when none.
    pub cost_basis: Option<String>,
    /// Whether each group's team gets its own section.
    pub is_sent_to_group_teams: bool,
    /// Addresses outside the project.
    pub email_addresses: Vec<String>,
    /// Slack channels.
    pub slack_channel_names: Vec<String>,
    /// Microsoft Teams channels.
    pub microsoft_teams_channel_names: Vec<String>,
    /// The Microsoft Teams team its channels are in.
    pub microsoft_teams_team_name: Option<String>,
    /// The Cloud admin who set the addresses and channels.
    pub outside_recipients_set_by_user_id: Option<String>,
    /// Its time zone.
    pub timezone: Option<String>,
    /// The people it names.
    pub recipient_user_ids: Vec<String>,
    /// The teams it names.
    pub recipient_team_ids: Vec<String>,
}

fn texts_of(value: Option<Value>) -> Vec<String> {
    value
        .and_then(|value| match value {
            Value::Array(items) => Some(
                items
                    .into_iter()
                    .filter_map(|item| item.as_str().map(str::to_string))
                    .collect(),
            ),
            _ => None,
        })
        .unwrap_or_default()
}

impl StoredReport {
    /// The report `id`, as OneUptime reads it (`loadReport`); `None` when
    /// there is none.
    pub async fn load(pool: &PgPool, id: &str) -> Result<Option<Self>, sqlx::Error> {
        let Ok(id) = Uuid::parse_str(id) else {
            return Ok(None);
        };
        let Some(row) = sqlx::query(
            r#"SELECT "_id"::text AS id, "projectId"::text AS project_id, "name", "isEnabled",
                "scope", "cloudAccountId"::text AS cloud_account_id,
                "cloudCostViewId"::text AS cloud_cost_view_id,
                "cloudCostGroupId"::text AS cloud_cost_group_id, "period", "costBasis",
                "isSentToGroupTeams", "emailAddresses", "slackChannelNames",
                "microsoftTeamsChannelNames", "microsoftTeamsTeamName",
                "outsideRecipientsSetByUserId"::text AS outside_setter, "timezone"
            FROM "CloudCostReport" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(pool)
        .await?
        else {
            return Ok(None);
        };
        let recipient_user_ids: Vec<String> = sqlx::query_scalar(
            r#"SELECT "userId"::text FROM "CloudCostReportUser" WHERE "cloudCostReportId" = $1 ORDER BY "userId""#,
        )
        .bind(id)
        .fetch_all(pool)
        .await?;
        let recipient_team_ids: Vec<String> = sqlx::query_scalar(
            r#"SELECT "teamId"::text FROM "CloudCostReportTeam" WHERE "cloudCostReportId" = $1 ORDER BY "teamId""#,
        )
        .bind(id)
        .fetch_all(pool)
        .await?;
        Ok(Some(Self {
            id: row.try_get("id")?,
            project_id: row
                .try_get::<Option<String>, _>("project_id")?
                .unwrap_or_default(),
            name: row
                .try_get::<Option<String>, _>("name")?
                .unwrap_or_default(),
            is_enabled: row
                .try_get::<Option<bool>, _>("isEnabled")?
                .unwrap_or(false),
            scope: row.try_get("scope")?,
            cloud_account_id: row.try_get("cloud_account_id")?,
            cloud_cost_view_id: row.try_get("cloud_cost_view_id")?,
            cloud_cost_group_id: row.try_get("cloud_cost_group_id")?,
            period: row.try_get("period")?,
            cost_basis: row.try_get("costBasis")?,
            is_sent_to_group_teams: row
                .try_get::<Option<bool>, _>("isSentToGroupTeams")?
                .unwrap_or(false),
            email_addresses: texts_of(row.try_get("emailAddresses")?),
            slack_channel_names: texts_of(row.try_get("slackChannelNames")?),
            microsoft_teams_channel_names: texts_of(row.try_get("microsoftTeamsChannelNames")?),
            microsoft_teams_team_name: row.try_get("microsoftTeamsTeamName")?,
            outside_recipients_set_by_user_id: row.try_get("outside_setter")?,
            timezone: row.try_get("timezone")?,
            recipient_user_ids,
            recipient_team_ids,
        }))
    }

    /// What it is of: every account when it says nothing.
    pub fn scope(&self) -> &str {
        self.scope
            .as_deref()
            .filter(|scope| !scope.is_empty())
            .unwrap_or("AllAccounts")
    }

    /// Its period as stored: last week when it says nothing.
    pub fn period(&self) -> &str {
        self.period
            .as_deref()
            .filter(|period| !period.is_empty())
            .unwrap_or("LastWeek")
    }

    /// The days a report sent at `at` covers, and the days before (`getWindows`).
    pub fn windows(&self, at: DateTime<Utc>) -> (CostWindow, CostWindow) {
        // A period it does not know reads as the month to date, as Node's does.
        let period = ReportPeriod::parse(self.period()).unwrap_or(ReportPeriod::MonthToDate);
        let window = report_window(period, at, self.timezone.as_deref());
        (window, previous_window(window))
    }
}

/// A line of a section: a service, or a view's group (`CloudCostReportLine`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportLine {
    /// Its key.
    pub key: String,
    /// What it is called.
    pub name: String,
    /// What it cost.
    pub amount: f64,
    /// What it cost in the period before.
    pub previous_amount: f64,
}

/// A budget for what the report is of, or for a group of the cost view it is of, as its own
/// page says it on the report's last day (`CloudCostReportBudgetLine`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BudgetLine {
    /// Its name.
    pub name: String,
    /// The group it is for, in a cost view's report.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group_name: Option<String>,
    /// What its period may cost, or - of a year split by month - this month's share.
    pub amount: f64,
    /// What that came to through the report's last day.
    pub spent: f64,
    /// The first of its months, "2026-10".
    pub month: String,
    /// The last of them, "2026-12": the same as the first for a month's.
    pub last_month: String,
    /// The basis it is watched on.
    pub basis: String,
}

/// A day that cost more than usual (`CloudCostReportUnusualDay`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UnusualDay {
    /// The day.
    pub day: String,
    /// The account.
    pub account_name: String,
    /// The service, "" for the whole account.
    pub service: String,
    /// What it cost.
    pub amount: f64,
    /// What it usually costs.
    pub usual: f64,
}

/// A way to spend less (`CloudCostReportSaving`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Saving {
    /// What to do.
    pub action: String,
    /// To what.
    pub resource_name: String,
    /// In which account.
    pub account_name: String,
    /// What it saves a month.
    pub monthly_savings: f64,
}

/// The savings waiting.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SavingsSection {
    /// How many.
    pub count: u64,
    /// What they save a month.
    pub monthly_savings: f64,
    /// The largest.
    pub top: Vec<Saving>,
}

/// How much of the spend commitments covered, and how much of them was used.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitmentsSection {
    /// The share of what they could cover that they covered.
    pub covered_percent: Option<f64>,
    /// The share of them used.
    pub used_percent: Option<f64>,
    /// Whether any account has one.
    pub has_commitments: bool,
}

/// What no group of a view takes.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Unallocated {
    /// In the period.
    pub amount: f64,
    /// In the period before.
    pub previous_amount: f64,
}

/// What the report says of its spend (`CloudCostReportSection`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportSection {
    /// "summary", or "group" for a cost group's.
    pub kind: String,
    /// The group, for a group's.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group_id: Option<String>,
    /// What it is of: an account's name, a view's or a group's; "" for every account.
    pub name: String,
    /// The period's spend.
    pub total: f64,
    /// The period before's.
    pub previous_total: f64,
    /// The services that rose the most.
    pub rises: Vec<ReportLine>,
    /// The services that fell the most.
    pub falls: Vec<ReportLine>,
    /// A view's groups.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub groups: Option<Vec<ReportLine>>,
    /// What no group of a view takes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unallocated: Option<Unallocated>,
    /// The budgets for what the section is of, then those for a view's groups.
    pub budgets: Vec<BudgetLine>,
    /// The period's unusual days.
    pub unusual_days: Vec<UnusualDay>,
    /// The savings waiting.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub savings: Option<SavingsSection>,
    /// The commitments.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commitments: Option<CommitmentsSection>,
}

/// An account in another currency than the figures'.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AccountCurrency {
    /// The account.
    pub name: String,
    /// Its currency.
    pub currency: String,
}

/// What a report says, read as one reader may (`CloudCostReportContent`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportContent {
    /// The report.
    pub report_id: String,
    /// Its name.
    pub report_name: String,
    /// Its project's.
    pub project_name: String,
    /// What it is of.
    pub scope: String,
    /// Its period.
    pub period: String,
    /// Its first day.
    pub start: String,
    /// Its last day.
    pub last_day: String,
    /// The period before's first day.
    pub previous_start: String,
    /// The period before's last day.
    pub previous_last_day: String,
    /// The figures' currency.
    pub currency: String,
    /// Their basis.
    pub basis: String,
    /// What it says of the spend.
    pub section: ReportSection,
    /// The accounts left out, billed in another currency.
    pub other_currencies: Vec<AccountCurrency>,
    /// The accounts in the figures as their cloud converted them to US dollars.
    pub converted_currencies: Vec<AccountCurrency>,
    /// Costs on the report's days.
    pub costs_url: String,
    /// The figures as a CSV.
    pub csv: String,
    /// What the CSV is called.
    pub csv_file_name: String,
    /// When it was read.
    pub read_at: String,
}

/// Where a report's figures are read from.
#[derive(Debug, Clone, Copy)]
pub struct Sources<'a> {
    /// The database.
    pub pool: &'a PgPool,
    /// The costs.
    pub clickhouse: &'a ClickHouseClient,
}

/// What a report is worked out for (`CloudCostReportBuildRequest`).
#[derive(Debug, Clone, Copy)]
pub struct BuildRequest<'a> {
    /// The report.
    pub report: &'a StoredReport,
    /// Its project's name.
    pub project_name: &'a str,
    /// The props of whoever the figures are for.
    pub props: &'a InteractionProps,
    /// When it is sent: what its days are worked out from.
    pub at: DateTime<Utc>,
    /// The group of a cost view whose section this is, alone.
    pub group_id: Option<&'a str>,
    /// Where the Dashboard is: "https://oneuptime.example/dashboard".
    pub dashboard_url: &'a str,
}

/// The smallest change a mover shows: a cent's worth, or half a percent of the total.
fn mover_minimum(total: f64) -> f64 {
    0.01f64.max(total.abs() * 0.005)
}

fn service_name(key: &str) -> String {
    if key.is_empty() {
        "Unnamed service".to_string()
    } else {
        key.to_string()
    }
}

fn to_lines(shares: &[ComparedShare], name_of: impl Fn(&str) -> String) -> Vec<ReportLine> {
    shares
        .iter()
        .map(|share| ReportLine {
            key: share.key.clone(),
            name: name_of(&share.key),
            amount: share.amount,
            previous_amount: share.previous_amount,
        })
        .collect()
}

/// `getCostsUrl`: Costs on exactly the report's days and basis - an
/// account's own Costs for a report of one, or Costs by a cost view's groups.
pub fn costs_url(
    dashboard_url: &str,
    report: &StoredReport,
    window: CostWindow,
    basis: &str,
    view_id: Option<&str>,
) -> String {
    let (start, last_day) = window.day_texts();
    let base = dashboard_url.trim_end_matches('/');
    let path = match report.cloud_account_id.as_deref() {
        Some(account) if report.scope() == "Account" => {
            format!("/{}/cloud/accounts/{account}/costs", report.project_id)
        }
        _ => format!("/{}/cloud/costs", report.project_id),
    };
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    query
        .append_pair("start", &start)
        .append_pair("end", &last_day)
        .append_pair("basis", basis);
    if let Some(view_id) = view_id {
        query
            .append_pair("by", "group")
            .append_pair("view", view_id);
    }
    format!("{base}{path}?{}", query.finish())
}

fn store_of(pool: &PgPool) -> PgService {
    PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::without_key(),
    )
}

fn text_of(row: &PgRow, column: &str) -> String {
    match row.get(column) {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Object(object)) => object
            .get("value")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        _ => String::new(),
    }
}

fn number_of(row: &PgRow, column: &str) -> f64 {
    let number = match row.get(column) {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(0.0),
        Some(Value::String(text)) => text.trim().parse::<f64>().unwrap_or(0.0),
        Some(Value::Object(object)) => object.get("value").and_then(Value::as_f64).unwrap_or(0.0),
        _ => 0.0,
    };
    if number.is_finite() {
        number
    } else {
        0.0
    }
}

/// The accounts in another currency than `currency`: in the figures as
/// their cloud converted them, or left out (`getAccountsInOtherCurrencies`).
fn accounts_in_other_currencies(
    accounts: &[CostAccount],
    currency: &str,
) -> (Vec<AccountCurrency>, Vec<AccountCurrency>) {
    let mut left_out = Vec::new();
    let mut converted = Vec::new();
    for account in accounts {
        let Some(summary) = account.summary_currency() else {
            continue;
        };
        if summary.state != CostState::Reading
            || summary.currency.is_empty()
            || summary.currency.to_uppercase() == currency.to_uppercase()
        {
            continue;
        }
        let entry = AccountCurrency {
            name: account.display_name().to_string(),
            currency: summary.currency.to_uppercase(),
        };
        if is_converted(&summary, currency) {
            converted.push(entry);
        } else {
            left_out.push(entry);
        }
    }
    (left_out, converted)
}

/// The days, currency and basis every figure of a report is read in.
#[derive(Debug, Clone, Copy)]
struct Figures<'a> {
    window: CostWindow,
    previous: CostWindow,
    currency: &'a str,
    basis: Basis,
    at: DateTime<Utc>,
}

impl Figures<'_> {
    /// A comparison by service as the CSV the page's Download CSV gives.
    fn services_csv(&self, services: &Comparison) -> String {
        let (start, last_day) = self.window.day_texts();
        let (previous_start, previous_last_day) = self.previous.day_texts();
        comparison_csv(
            &services.shares,
            &services.rest,
            &CsvContext {
                dimension: Dimension::Service,
                start: &start,
                last_day: &last_day,
                currency: self.currency,
                basis: Some(self.basis.as_str()),
                tag_key: None,
                names: &HashMap::new(),
            },
            &previous_start,
            &previous_last_day,
        )
    }

    /// What is asked of a cost view's allocation over `window`.
    fn allocation_request(&self, window: CostWindow, extras: Extras) -> AllocationRequest {
        AllocationRequest {
            currency: Some(self.currency.to_string()),
            basis: Some(self.basis),
            extras,
            ..AllocationRequest::of(window, self.at)
        }
    }
}

/// A section, the cost view it was read through - its ID and name - and its figures as a CSV.
struct BuiltSection {
    section: ReportSection,
    view: Option<(String, String)>,
    csv: String,
}

/// Works out what a report says for one reader (`CloudCostReportBuilder.build`).
pub async fn build(
    sources: Sources<'_>,
    request: BuildRequest<'_>,
) -> Result<ReportContent, AnalyticsApiError> {
    let report = request.report;
    let scope_name = report.scope();
    let is_account = scope_name == "Account";
    let (window, previous) = report.windows(request.at);
    let basis = match report.cost_basis.as_deref().and_then(Basis::parse) {
        Some(basis) => basis,
        None => project_cost_basis(sources.pool, &report.project_id).await?,
    };
    let accounts = read_cost_accounts(sources.pool, &report.project_id, request.props).await?;
    let in_scope: Vec<CostAccount> = if is_account {
        accounts
            .into_iter()
            .filter(|account| Some(&account.id) == report.cloud_account_id.as_ref())
            .collect()
    } else {
        accounts
    };
    if is_account && in_scope.is_empty() {
        return Err(AnalyticsApiError::BadData(
            "The report's account was not found. It may have been deleted, or the person it is read for may not read it."
                .to_string(),
        ));
    }
    let currency = accounts_currency(&in_scope);
    let (other_currencies, converted_currencies) =
        accounts_in_other_currencies(&in_scope, &currency);
    let figures = Figures {
        window,
        previous,
        currency: &currency,
        basis,
        at: request.at,
    };
    let project_id = Uuid::parse_str(&report.project_id)
        .map_err(|_| AnalyticsApiError::BadData("The report names no project.".to_string()))?;
    let allocations =
        AllocationReader::new(sources.clickhouse, sources.pool, request.props, project_id);

    let is_of_a_group =
        scope_name == "CostGroup" || (scope_name == "CostView" && request.group_id.is_some());
    let built = if is_of_a_group {
        let group_id = request
            .group_id
            .or(report.cloud_cost_group_id.as_deref())
            .ok_or_else(|| {
                AnalyticsApiError::BadData("The report names no cost group.".to_string())
            })?;
        group_section(sources, &request, &allocations, group_id, &figures).await?
    } else {
        summary_section(sources, &request, &figures, &in_scope, &allocations).await?
    };

    let account_name = if is_account {
        in_scope.first().map(|account| account.name.as_str())
    } else if is_of_a_group {
        Some(built.section.name.as_str())
    } else {
        None
    };
    let (start, last_day) = window.day_texts();
    let (previous_start, previous_last_day) = previous.day_texts();
    let csv_file_name = FileName {
        what: "cloud-costs",
        dimension: Some(if scope_name == "CostView" && !is_of_a_group {
            Dimension::Group
        } else {
            Dimension::Service
        }),
        tag_key: None,
        view_name: built.view.as_ref().map(|(_, name)| name.as_str()),
        account_name,
        basis: Some(basis.as_str()),
        start: Some(&start),
        last_day: Some(&last_day),
    }
    .to_file_name();
    let costs_url = costs_url(
        request.dashboard_url,
        report,
        window,
        basis.as_str(),
        built.view.as_ref().map(|(id, _)| id.as_str()),
    );
    Ok(ReportContent {
        report_id: report.id.clone(),
        report_name: report.name.clone(),
        project_name: request.project_name.to_string(),
        scope: scope_name.to_string(),
        period: report.period().to_string(),
        start,
        last_day,
        previous_start,
        previous_last_day,
        currency,
        basis: basis.as_str().to_string(),
        section: built.section,
        other_currencies,
        converted_currencies,
        costs_url,
        csv: built.csv,
        csv_file_name,
        read_at: request.at.to_rfc3339_opts(SecondsFormat::Millis, true),
    })
}

/// The section of every account, of one, or of a cost view: the spend by service, and a
/// view's groups beside it.
async fn summary_section(
    sources: Sources<'_>,
    request: &BuildRequest<'_>,
    figures: &Figures<'_>,
    in_scope: &[CostAccount],
    allocations: &AllocationReader<'_>,
) -> Result<BuiltSection, AnalyticsApiError> {
    let report = request.report;
    let account_id = report
        .cloud_account_id
        .clone()
        .filter(|_| report.scope() == "Account");
    let caller = caller_reading_as(request.props, sources.pool).await?;
    let reader = CloudCostReader::new(sources.clickhouse, &caller);
    let costs = CostScope {
        cloud_account_ids: account_id.clone().map(|id| vec![id]),
        resource_id: None,
        services: None,
        currency: figures.currency.to_string(),
        start: figures.window.start_at(),
        end: figures.window.end_at(),
        basis: figures.basis,
    };
    let services = read_comparison(
        &reader,
        &costs,
        figures.previous,
        Dimension::Service,
        None,
        None,
    )
    .await?;
    let (rises, falls) = movers(&services, REPORT_MOVERS, mover_minimum(services.total));
    let mut section = ReportSection {
        kind: "summary".to_string(),
        group_id: None,
        name: account_id
            .and_then(|_| in_scope.first())
            .map(|account| account.display_name().to_string())
            .unwrap_or_default(),
        total: services.total,
        previous_total: services.previous_total,
        rises: to_lines(&rises, service_name),
        falls: to_lines(&falls, service_name),
        groups: None,
        unallocated: None,
        budgets: Vec::new(),
        unusual_days: read_unusual_days(&reader, &costs, figures.window, in_scope).await?,
        savings: read_savings(
            sources.pool,
            request.props,
            &report.project_id,
            in_scope,
            figures.currency,
        )
        .await?,
        commitments: commitments_of(in_scope, figures.currency),
    };
    if report.scope() != "CostView" {
        let covered = match report.cloud_account_id.as_deref() {
            Some(account) if report.scope() == "Account" => Covered::Account(account),
            _ => Covered::EveryAccount,
        };
        section.budgets = read_budgets(sources, request, allocations, &covered, figures).await?;
        return Ok(BuiltSection {
            section,
            view: None,
            csv: figures.services_csv(&services),
        });
    }

    let view_id = report
        .cloud_cost_view_id
        .as_deref()
        .ok_or_else(|| AnalyticsApiError::BadData("The report names no cost view.".to_string()))?;
    let allocation = allocations
        .read(
            view_id,
            &figures.allocation_request(figures.window, Extras::NONE),
        )
        .await?;
    let names: HashMap<&str, &str> = allocation
        .groups
        .iter()
        .map(|group| (group.id.as_str(), group.name.as_str()))
        .collect();
    let groups = group_comparison(&allocation);
    let listed = groups.shares.len().min(REPORT_GROUPS);
    section.name = allocation.view_name.clone();
    // What the view charges: the cloud's spend and its custom line items.
    section.total = allocation.total;
    section.previous_total = allocation.previous_total.unwrap_or(0.0);
    section.groups = Some(to_lines(
        groups.shares.get(..listed).unwrap_or_default(),
        |key| names.get(key).copied().unwrap_or(key).to_string(),
    ));
    section.unallocated = Some(Unallocated {
        amount: allocation.unallocated.total,
        previous_amount: allocation.unallocated.previous_total.unwrap_or(0.0),
    });
    let covered = Covered::View(&names);
    section.budgets = read_budgets(sources, request, allocations, &covered, figures).await?;
    Ok(BuiltSection {
        section,
        csv: allocation_csv(&allocation),
        view: Some((view_id.to_string(), allocation.view_name)),
    })
}

/// One cost group's section (`buildGroupSection`): what it is charged against the period
/// before, its services that rose and fell the most, its budgets and its unusual days.
async fn group_section(
    sources: Sources<'_>,
    request: &BuildRequest<'_>,
    allocations: &AllocationReader<'_>,
    group_id: &str,
    figures: &Figures<'_>,
) -> Result<BuiltSection, AnalyticsApiError> {
    let of = |window: CostWindow, compare_with_previous: bool, extras: Extras| AllocationRequest {
        interval: Some(Interval::Day),
        compare_with_previous,
        ..figures.allocation_request(window, extras)
    };
    // Each day of the period and the 14 before it, for its unusual days.
    let judged = CostWindow {
        start: figures.window.start - Duration::days(ANOMALY_BASELINE_DAYS),
        last_day: figures.window.last_day,
    };
    let (now, before, by_day) = (
        of(figures.window, true, Extras::GROUP_SERVICES),
        of(figures.previous, false, Extras::GROUP_SERVICES),
        of(judged, false, Extras::NONE),
    );
    let ((allocation, group), (_, before), (days, group_by_day)) = tokio::try_join!(
        allocations.read_group(group_id, &now),
        allocations.read_group(group_id, &before),
        allocations.read_group(group_id, &by_day),
    )?;
    let of_services = |group: &GroupAllocation| Breakdown {
        shares: group
            .top_services
            .iter()
            .flatten()
            .map(|share| Share {
                key: share.key.clone(),
                amount: share.amount,
            })
            .collect(),
        rest: Vec::new(),
        total: group.total,
    };
    let services = compare(of_services(&group), of_services(&before));
    let (rises, falls) = movers(&services, REPORT_MOVERS, mover_minimum(group.total));

    // The group's day-by-day total, as one "service": its whole.
    let totals: DailyServiceTotals = days
        .buckets
        .iter()
        .zip(&group_by_day.series)
        .map(|(day, amount)| (day.clone(), vec![(group.name.clone(), *amount)]))
        .collect();
    let mut unusual_days: Vec<UnusualDay> = Vec::new();
    let mut day = figures.window.start;
    while day <= figures.window.last_day {
        // The whole of the group, once: its one "service" is itself.
        unusual_days.extend(
            day_anomalies(&totals, day)
                .into_iter()
                .filter(|anomaly| anomaly.service.is_empty())
                .map(|anomaly| UnusualDay {
                    day: anomaly.day,
                    account_name: String::new(),
                    service: String::new(),
                    amount: anomaly.amount,
                    usual: anomaly.usual,
                }),
        );
        day += Duration::days(1);
    }
    unusual_days.sort_by(|a, b| increase_of(b).total_cmp(&increase_of(a)));
    unusual_days.truncate(REPORT_UNUSUAL_DAYS);
    let covered = Covered::Group(group_id);
    let budgets = read_budgets(sources, request, allocations, &covered, figures).await?;

    Ok(BuiltSection {
        csv: figures.services_csv(&services),
        section: ReportSection {
            kind: "group".to_string(),
            group_id: Some(group.id),
            name: group.name,
            total: group.total,
            previous_total: group.previous_total.unwrap_or(0.0),
            rises: to_lines(&rises, service_name),
            falls: to_lines(&falls, service_name),
            groups: None,
            unallocated: None,
            budgets,
            unusual_days,
            savings: None,
            commitments: None,
        },
        view: Some((allocation.view_id, allocation.view_name)),
    })
}

/// What a section is of, and so whose budgets it names.
enum Covered<'a> {
    /// Every account.
    EveryAccount,
    /// One account.
    Account(&'a str),
    /// One cost group.
    Group(&'a str),
    /// A cost view: every account, and its groups - their names by their IDs.
    View(&'a HashMap<&'a str, &'a str>),
}

impl Covered<'_> {
    /// Whether `budget` is for all of what is covered.
    fn is_budget_of_all(&self, budget: &StoredBudget) -> bool {
        let read = &budget.read;
        let is = |id: Option<Uuid>, covered: &str| {
            id.is_some_and(|id| id.to_string().eq_ignore_ascii_case(covered))
        };
        match (self, read.scope) {
            (Self::EveryAccount | Self::View(_), BudgetScope::AllAccounts) => true,
            (Self::Account(id), BudgetScope::Account) => is(read.cloud_account_id, id),
            (Self::Group(id), BudgetScope::CostGroup) => is(read.cloud_cost_group_id, id),
            _ => false,
        }
    }

    /// The name of the group of a covered view that `budget` is for.
    fn budgeted_group(&self, budget: &StoredBudget) -> Option<String> {
        match self {
            Self::View(names) if budget.read.scope == BudgetScope::CostGroup => {
                let id = budget.read.cloud_cost_group_id?.to_string();
                names.get(id.as_str()).map(|name| (*name).to_string())
            }
            _ => None,
        }
    }
}

/// The budgets for what is covered, in the figures' currency, by name, and after them those
/// for the groups of a cost view: each on its own basis over its own period, up to the
/// report's last day, as its own page says it on that day (`readBudgets`).
async fn read_budgets(
    sources: Sources<'_>,
    request: &BuildRequest<'_>,
    allocations: &AllocationReader<'_>,
    covered: &Covered<'_>,
    figures: &Figures<'_>,
) -> Result<Vec<BudgetLine>, AnalyticsApiError> {
    let table = find_pg_table("CloudBudget").ok_or_else(|| {
        AnalyticsApiError::Internal("CloudBudget missing from Schema-IR".to_string())
    })?;
    let project_id = &request.report.project_id;
    let query = json!({"projectId": project_id, "isEnabled": true});
    let select: Map<String, Value> = SPEND_SELECT
        .into_iter()
        .chain(["name"])
        .map(|column| (column.to_string(), json!(true)))
        .collect();
    let sort = json!({"name": "ASC"});
    let rows = store_of(sources.pool)
        .find_by(
            table,
            query.as_object().cloned().unwrap_or_default(),
            Some(&select),
            sort.as_object(),
            0,
            LIMIT_PER_PROJECT,
            request.props,
            false,
        )
        .await
        .map_err(refused_by_store)?
        .rows;
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let project_basis = project_cost_basis(sources.pool, project_id).await?;
    let mut named: Vec<(Option<String>, String, StoredBudget)> = Vec::new();
    for row in &rows {
        let basis = StoredBudget::own_basis(row).unwrap_or(project_basis);
        let budget = StoredBudget::of_row(row, basis, figures.window.last_day);
        if !budget.read.currency.eq_ignore_ascii_case(figures.currency) {
            continue;
        }
        let group = covered.budgeted_group(&budget);
        if group.is_some() || covered.is_budget_of_all(&budget) {
            named.push((group, text_of(row, "name"), budget));
        }
    }
    named.sort_by_key(|(group, _, _)| group.is_some());
    named.truncate(REPORT_BUDGETS);
    let budgets: Vec<StoredBudget> = named.iter().map(|(_, _, budget)| budget.clone()).collect();
    let spent = spent_of(allocations, &budgets).await?;
    Ok(named
        .into_iter()
        .zip(spent)
        .map(|((group_name, name, budget), spent)| {
            let months = &budget.window.window.months;
            BudgetLine {
                name,
                group_name,
                amount: budget.window.amount,
                spent,
                month: months.first().cloned().unwrap_or_default(),
                last_month: months.last().cloned().unwrap_or_default(),
                basis: budget.read.basis.as_str().to_string(),
            }
        })
        .collect())
}

/// The period's unusual days, by the rule budgets alert on: each day of it
/// held to the 14 days before, account by account, the largest increases
/// first (`readUnusualDays`).
async fn read_unusual_days(
    reader: &CloudCostReader<'_>,
    costs: &CostScope,
    window: CostWindow,
    accounts: &[CostAccount],
) -> Result<Vec<UnusualDay>, AnalyticsApiError> {
    let mut scope = costs.clone();
    scope.start = day_start(window.start - Duration::days(ANOMALY_BASELINE_DAYS));
    let sums = reader
        .sums(&scope, &["cloudAccountId", "service"], true)
        .await?;
    let mut by_account: Vec<(String, DailyServiceTotals)> = Vec::new();
    for sum in sums {
        let account = sum.key("cloudAccountId").to_string();
        let service = sum.key("service").to_string();
        let day = sum.day.clone().unwrap_or_default();
        let days = match by_account.iter().position(|(known, _)| *known == account) {
            Some(index) => &mut by_account[index].1,
            None => {
                by_account.push((account, Vec::new()));
                let last = by_account.len() - 1;
                &mut by_account[last].1
            }
        };
        let services = match days.iter().position(|(known, _)| *known == day) {
            Some(index) => &mut days[index].1,
            None => {
                days.push((day, Vec::new()));
                let last = days.len() - 1;
                &mut days[last].1
            }
        };
        match services.iter_mut().find(|(known, _)| *known == service) {
            Some((_, amount)) => *amount += sum.value,
            None => services.push((service, sum.value)),
        }
    }
    let names: HashMap<&str, &str> = accounts
        .iter()
        .map(|account| (account.id.as_str(), account.display_name()))
        .collect();
    let mut found: Vec<UnusualDay> = Vec::new();
    for (account, totals) in &by_account {
        let mut day = window.start;
        while day <= window.last_day {
            for anomaly in day_anomalies(totals, day) {
                found.push(UnusualDay {
                    day: anomaly.day,
                    account_name: names
                        .get(account.as_str())
                        .copied()
                        .unwrap_or_default()
                        .to_string(),
                    service: anomaly.service,
                    amount: anomaly.amount,
                    usual: anomaly.usual,
                });
            }
            day += Duration::days(1);
        }
    }
    found.sort_by(|a, b| {
        increase_of(b)
            .total_cmp(&increase_of(a))
            .then_with(|| locale_compare(&a.day, &b.day))
    });
    found.truncate(REPORT_UNUSUAL_DAYS);
    Ok(found)
}

/// How much more than usual a day was, for the order of the unusual days:
/// the larger first, and the same increase - `0` and `-0` alike, as
/// JavaScript's `||` falls through both - by day.
fn increase_of(day: &UnusualDay) -> f64 {
    let increase = day.amount - day.usual;
    if increase == 0.0 || increase.is_nan() {
        0.0
    } else {
        increase
    }
}

/// The savings waiting in the accounts: how many and what they save a
/// month, as Savings adds them up, and the largest of them (`readSavings`).
async fn read_savings(
    pool: &PgPool,
    props: &InteractionProps,
    project_id: &str,
    accounts: &[CostAccount],
    currency: &str,
) -> Result<Option<SavingsSection>, AnalyticsApiError> {
    if accounts.is_empty() {
        return Ok(None);
    }
    let summaries: Vec<_> = accounts
        .iter()
        .map(|account| read_savings_summary(account.savings_summary.as_ref()))
        .collect();
    let totals = total_savings(&summaries, Some(currency));
    if totals.count == 0 {
        return Ok(None);
    }
    let table = find_pg_table("CloudCostRecommendation").ok_or_else(|| {
        AnalyticsApiError::Internal("CloudCostRecommendation missing from Schema-IR".to_string())
    })?;
    let ids: Vec<&str> = accounts.iter().map(|account| account.id.as_str()).collect();
    let mut query = Map::new();
    query.insert("projectId".to_string(), json!(project_id));
    query.insert(
        "cloudAccountId".to_string(),
        json!({"_type": "Includes", "value": ids}),
    );
    query.insert("currency".to_string(), json!(currency));
    let select = json!({
        "_id": true, "action": true, "kind": true, "resourceName": true,
        "resourceId": true, "monthlySavings": true, "cloudAccountId": true,
    });
    let sort = json!({"monthlySavings": "DESC"});
    let recommendations = store_of(pool)
        .find_by(
            table,
            query,
            select.as_object(),
            sort.as_object(),
            0,
            REPORT_SAVINGS,
            props,
            false,
        )
        .await
        .map_err(refused_by_store)?
        .rows;
    let names: HashMap<&str, &str> = accounts
        .iter()
        .map(|account| (account.id.as_str(), account.display_name()))
        .collect();
    let top = recommendations
        .iter()
        .map(|recommendation| {
            let action = text_of(recommendation, "action");
            let kind = text_of(recommendation, "kind");
            let resource_name = Some(text_of(recommendation, "resourceName"))
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| text_of(recommendation, "resourceId"));
            let account = text_of(recommendation, "cloudAccountId");
            Saving {
                action: saving_action_text(Some(&action), Some(&kind)),
                resource_name,
                account_name: names
                    .get(account.as_str())
                    .copied()
                    .unwrap_or_default()
                    .to_string(),
                monthly_savings: number_of(recommendation, "monthlySavings"),
            }
        })
        .collect();
    // What they save a month is added up in one currency: in another, the
    // report does not say a figure it cannot convert.
    let monthly_savings = if totals.currency.to_uppercase() == currency.to_uppercase() {
        totals.monthly_savings
    } else {
        0.0
    };
    Ok(Some(SavingsSection {
        count: totals.count,
        monthly_savings,
        top,
    }))
}

/// How much of the accounts' spend commitments covered, and how much was
/// used (`getCommitments`).
fn commitments_of(accounts: &[CostAccount], currency: &str) -> Option<CommitmentsSection> {
    let summaries: Vec<_> = accounts
        .iter()
        .map(|account| {
            read_savings_summary(account.savings_summary.as_ref())
                .and_then(|summary| summary.commitments)
        })
        .collect();
    let totals = total_commitments(&summaries, currency);
    if totals.accounts_read == 0 {
        return None;
    }
    Some(CommitmentsSection {
        covered_percent: coverage_percent(&totals),
        used_percent: utilization_percent(&totals),
        has_commitments: totals.accounts_with_commitments > 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    fn day(text: &str) -> NaiveDate {
        NaiveDate::parse_from_str(text, "%Y-%m-%d").unwrap_or_default()
    }

    #[test]
    fn the_button_opens_costs_on_the_report_s_days() {
        let report = StoredReport {
            project_id: "p1".to_string(),
            scope: Some("Account".to_string()),
            cloud_account_id: Some("a1".to_string()),
            ..StoredReport::default()
        };
        let window = CostWindow {
            start: day("2026-11-30"),
            last_day: day("2026-12-06"),
        };
        assert_eq!(
            costs_url(
                "https://example.com/dashboard/",
                &report,
                window,
                "net",
                None
            ),
            "https://example.com/dashboard/p1/cloud/accounts/a1/costs?start=2026-11-30&end=2026-12-06&basis=net"
        );
        let every = StoredReport {
            scope: None,
            ..report
        };
        assert_eq!(
            costs_url(
                "https://example.com/dashboard",
                &every,
                window,
                "amortized",
                Some("v1")
            ),
            "https://example.com/dashboard/p1/cloud/costs?start=2026-11-30&end=2026-12-06&basis=amortized&by=group&view=v1"
        );
    }

    #[test]
    fn a_report_covers_its_period_in_its_time_zone() {
        let report = StoredReport {
            timezone: Some("America/New_York".to_string()),
            ..StoredReport::default()
        };
        // Monday 00:30 UTC is still Sunday in New York: the week before that.
        let at = DateTime::parse_from_rfc3339("2026-12-14T00:30:00Z")
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default();
        let (window, previous) = report.windows(at);
        assert_eq!(
            window.day_texts(),
            ("2026-11-30".to_string(), "2026-12-06".to_string())
        );
        assert_eq!(
            previous.day_texts(),
            ("2026-11-23".to_string(), "2026-11-29".to_string())
        );
        let month = StoredReport {
            period: Some("MonthToDate".to_string()),
            ..report
        };
        let at = DateTime::parse_from_rfc3339("2026-12-01T02:00:00Z")
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default();
        assert_eq!(
            month.windows(at).0.day_texts(),
            ("2026-11-01".to_string(), "2026-11-30".to_string())
        );
    }

    #[test]
    fn currency_filters_commitments_row_parsers_and_figures_helpers_work() {
        // text_of & number_of
        let row = PgRow::from_iter([
            ("str".to_string(), json!("hello")),
            ("wrapped_str".to_string(), json!({"value": "wrapped"})),
            ("num".to_string(), json!(42.5)),
            ("str_num".to_string(), json!(" 12.25 ")),
            ("obj_num".to_string(), json!({"value": 7.5})),
            ("bad_num".to_string(), json!("nan")),
        ]);
        assert_eq!(text_of(&row, "str"), "hello");
        assert_eq!(text_of(&row, "wrapped_str"), "wrapped");
        assert_eq!(text_of(&row, "missing"), "");
        assert_eq!(number_of(&row, "num"), 42.5);
        assert_eq!(number_of(&row, "str_num"), 12.25);
        assert_eq!(number_of(&row, "obj_num"), 7.5);
        assert_eq!(number_of(&row, "bad_num"), 0.0);

        // increase_of
        let zero_day = UnusualDay {
            day: "2026-12-01".into(),
            account_name: "A".into(),
            service: "EC2".into(),
            amount: 10.0,
            usual: 10.0,
        };
        assert_eq!(increase_of(&zero_day), 0.0);
        let spike_day = UnusualDay {
            amount: 50.0,
            ..zero_day
        };
        assert_eq!(increase_of(&spike_day), 40.0);

        // accounts_in_other_currencies + commitments_of
        let accounts = vec![
            CostAccount {
                id: "a1".into(),
                name: "USD Acct".into(),
                provider: "aws".into(),
                account_id: "1".into(),
                provider_account_name: "USD Acct".into(),
                cloud_connection_id: None,
                cost_summary: Some(json!({"state": "reading", "currency": "USD"})),
                savings_summary: Some(json!({
                    "state": "reading",
                    "count": 2,
                    "monthlySavings": 100.0,
                    "currency": "USD",
                    "commitments": {
                        "state": "reading",
                        "currency": "USD",
                        "hasCommitments": true,
                        "eligibleCost": 1000.0,
                        "coveredCost": 750.0,
                        "committedSpend": 500.0,
                        "usedSpend": 450.0
                    }
                })),
            },
            CostAccount {
                id: "a2".into(),
                name: "EUR Converted".into(),
                provider: "gcp".into(),
                account_id: "2".into(),
                provider_account_name: "EUR Converted".into(),
                cloud_connection_id: None,
                cost_summary: Some(json!({
                    "state": "reading",
                    "currency": "EUR",
                    "originalCurrency": "EUR",
                    "convertedTo": "USD"
                })),
                savings_summary: None,
            },
            CostAccount {
                id: "a3".into(),
                name: "GBP Left Out".into(),
                provider: "azure".into(),
                account_id: "3".into(),
                provider_account_name: "GBP Left Out".into(),
                cloud_connection_id: None,
                cost_summary: Some(json!({"state": "reading", "currency": "GBP"})),
                savings_summary: None,
            },
            CostAccount {
                id: "a4".into(),
                name: "Paused".into(),
                provider: "aws".into(),
                account_id: "4".into(),
                provider_account_name: "Paused".into(),
                cloud_connection_id: None,
                cost_summary: Some(json!({"state": "failed", "currency": "JPY"})),
                savings_summary: None,
            },
        ];
        let (left_out, _converted) = accounts_in_other_currencies(&accounts, "USD");
        assert!(left_out
            .iter()
            .any(|a| a.name == "GBP Left Out" && a.currency == "GBP"));
        assert!(!left_out.iter().any(|a| a.name == "Paused"));
        let comm = commitments_of(&accounts, "USD");
        assert!(comm.is_some());
        assert!(commitments_of(&accounts[1..], "USD").is_none());

        // Figures helpers: services_csv & allocation_request
        let figs = Figures {
            window: CostWindow {
                start: day("2026-12-01"),
                last_day: day("2026-12-07"),
            },
            previous: CostWindow {
                start: day("2026-11-24"),
                last_day: day("2026-11-30"),
            },
            currency: "USD",
            basis: Basis::Amortized,
            at: Utc::now(),
        };
        let csv = figs.services_csv(&Comparison {
            shares: vec![ComparedShare {
                key: "Amazon EC2".into(),
                amount: 120.0,
                previous_amount: 100.0,
            }],
            rest: Vec::new(),
            total: 120.0,
            previous_total: 100.0,
        });
        assert!(csv.contains("Amazon EC2"));
        let alloc_req = figs.allocation_request(figs.window, Extras::NONE);
        assert_eq!(alloc_req.currency.as_deref(), Some("USD"));
    }

    #[tokio::test]
    async fn cloud_cost_reports_content_pg_coverage_push() -> Result<(), Box<dyn std::error::Error>>
    {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        assert!(StoredReport::load(&pool, "not-a-uuid").await?.is_none());
        assert!(StoredReport::load(&pool, &Uuid::new_v4().to_string())
            .await?
            .is_none());

        let pid = Uuid::new_v4();
        let uid = Uuid::new_v4();
        let tid = Uuid::new_v4();
        let rid = Uuid::new_v4();
        let aid = Uuid::new_v4();
        let bid = Uuid::new_v4();
        let recid = Uuid::new_v4();

        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdAt", "updatedAt")
               VALUES ($1, 'CostRep', $2, 1, NOW(), NOW())"#,
        )
        .bind(pid)
        .bind(format!("cost-rep-{pid}"))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "email", "name", "slug", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, 'Rep User', $3, 1, NOW(), NOW())"#,
        )
        .bind(uid)
        .bind(format!("rep-{uid}@example.com"))
        .bind(format!("rep-{uid}"))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, 'FinOps', $3, 1, NOW(), NOW())"#,
        )
        .bind(tid)
        .bind(pid)
        .bind(format!("finops-{tid}"))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "CloudAccount" ("_id", "projectId", "name", "provider", "accountId", "costSummary", "savingsSummary", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, 'Main AWS', 'aws', '123456789012',
                       '{"state":"reading","currency":"USD"}'::jsonb,
                       '{"state":"reading","count":1,"monthlySavings":125.0,"currency":"USD"}'::jsonb,
                       1, NOW(), NOW())"#,
        )
        .bind(aid)
        .bind(pid)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "CloudCostRecommendation" ("_id", "projectId", "cloudAccountId", "provider", "source", "recommendationId", "resourceId", "resourceName", "kind", "action", "monthlySavings", "currency", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, 'aws', 'aws-compute-optimizer', 'rec-1', 'i-1', 'web-1', 'idle', 'stop', 125.0, 'USD', 1, NOW(), NOW())"#,
        )
        .bind(recid)
        .bind(pid)
        .bind(aid)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "CloudBudget" ("_id", "projectId", "name", "isEnabled", "scope", "cloudAccountId", "monthlyAmount", "currency", "costBasis", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, 'Monthly Cap', TRUE, 'AllAccounts', NULL, 1000.0, 'USD', 'Amortized', 1, NOW(), NOW())"#,
        )
        .bind(bid)
        .bind(pid)
        .execute(&pool)
        .await?;
        sqlx::query(
            r##"INSERT INTO "CloudCostReport" ("_id", "projectId", "name", "isEnabled", "scope", "period", "costBasis", "recurringInterval", "emailAddresses", "slackChannelNames", "microsoftTeamsChannelNames", "timezone", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, 'Weekly FinOps', TRUE, 'AllAccounts', 'LastWeek', 'Amortized', '{"_type":"Recurring","value":{"intervalType":"Week","intervalCount":1}}'::jsonb, '["finops@example.com"]'::jsonb, '["#cloud-costs"]'::jsonb, '["FinOps"]'::jsonb, 'UTC', 1, NOW(), NOW())"##,
        )
        .bind(rid)
        .bind(pid)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "CloudCostReportUser" ("cloudCostReportId", "userId") VALUES ($1, $2)"#,
        )
        .bind(rid)
        .bind(uid)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "CloudCostReportTeam" ("cloudCostReportId", "teamId") VALUES ($1, $2)"#,
        )
        .bind(rid)
        .bind(tid)
        .execute(&pool)
        .await?;

        let loaded = StoredReport::load(&pool, &rid.to_string())
            .await?
            .ok_or("missing report")?;
        assert_eq!(loaded.scope(), "AllAccounts");
        assert_eq!(loaded.period(), "LastWeek");
        assert_eq!(loaded.recipient_user_ids.len(), 1);
        assert_eq!(loaded.recipient_team_ids.len(), 1);
        assert_eq!(loaded.email_addresses, vec!["finops@example.com"]);

        // Exercise read_savings with real PG recommendation + mismatched currency branch
        let accts = vec![CostAccount {
            id: aid.to_string(),
            name: "Main AWS".into(),
            provider: "aws".into(),
            account_id: "123456789012".into(),
            provider_account_name: "Main AWS".into(),
            cloud_connection_id: None,
            cost_summary: Some(json!({"state": "reading", "currency": "USD"})),
            savings_summary: Some(json!({
                "state": "reading",
                "count": 1,
                "monthlySavings": 125.0,
                "currency": "USD"
            })),
        }];
        let props = InteractionProps::root();
        assert!(read_savings(&pool, &props, &pid.to_string(), &[], "USD")
            .await?
            .is_none());
        let sav = read_savings(&pool, &props, &pid.to_string(), &accts, "USD").await?;
        assert!(sav
            .as_ref()
            .is_some_and(|s| s.count == 1 && s.top.len() == 1));

        // Exercise read_budgets & read_unusual_days against real ClickHouse when available
        if let Some((_ch_db, ch)) =
            ou_db_ch::testing::fresh_clickhouse_tables(&["CloudCostV1"]).await?
        {
            let scoped_props = InteractionProps {
                tenant_id: Some(pid.to_string()),
                ..InteractionProps::root()
            };
            let caller = caller_reading_as(&scoped_props, &pool).await?;
            let reader = CloudCostReader::new(&ch, &caller);
            let window = CostWindow {
                start: day("2026-12-01"),
                last_day: day("2026-12-07"),
            };
            let request = BuildRequest {
                report: &loaded,
                project_name: "Acme",
                props: &scoped_props,
                at: Utc::now(),
                group_id: None,
                dashboard_url: "https://oneuptime.example/dashboard",
            };
            let figures = Figures {
                window,
                previous: previous_window(window),
                currency: "USD",
                basis: Basis::Amortized,
                at: request.at,
            };
            let sources = Sources {
                pool: &pool,
                clickhouse: &ch,
            };
            let allocations = AllocationReader::new(&ch, &pool, &scoped_props, pid);
            let every_account = Covered::EveryAccount;
            let budgets =
                read_budgets(sources, &request, &allocations, &every_account, &figures).await?;
            assert_eq!(budgets.len(), 1);
            let scope = CostScope {
                cloud_account_ids: Some(vec![aid.to_string()]),
                resource_id: None,
                services: None,
                currency: "USD".to_string(),
                start: day_start(window.start),
                end: window.end_at(),
                basis: Basis::Amortized,
            };
            let unusual = read_unusual_days(&reader, &scope, window, &accts).await?;
            assert!(unusual.is_empty());
        }
        Ok(())
    }
}
