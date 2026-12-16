//! What a scheduled cost report says, read as its reader may read it
//! (`CloudCostReportBuilder`): worked out for the props of whoever it goes
//! to, so it never holds more than they may read.
//!
//! Every figure is the Costs page's own - the breakdown by service against
//! the period before, in the report's currency and on its cost basis, over
//! the report's days - and the report adds the services that rose and fell
//! the most, each budget it counts towards (its month through the report's
//! last day, on the budget's own basis), the period's unusual days against
//! the 14 days before each, the largest savings waiting and how much of the
//! spend commitments cover.
//!
//! A report of a cost view or of a cost group reads the view's allocation,
//! which this server does not work out yet: it is refused, saying so.

use super::figures::{
    coverage_percent, day_anomalies, read_savings_summary, saving_action_text, total_commitments,
    total_savings, utilization_percent, DailyServiceTotals, ANOMALY_BASELINE_DAYS,
};
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_analytics_api::cloud_cost::accounts::{
    accounts_currency, read_cost_accounts, refused_by_store, CostAccount,
};
use ou_analytics_api::cloud_cost::breakdown::{movers, read_comparison, ComparedShare, Dimension};
use ou_analytics_api::cloud_cost::csv::{comparison_csv, CsvContext, FileName};
use ou_analytics_api::cloud_cost::days::{
    day_start, day_text, month_start, previous_window, report_window, CostWindow, ReportPeriod,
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
/// The most budgets a report lists.
const REPORT_BUDGETS: u32 = 10;

/// What a report of a cost view or of a cost group is answered.
pub const VIEW_REPORT_NOT_SERVED: &str = "A report of a cost view or a cost group is not served by this OneUptime server yet. Report on every account or on one account.";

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

/// A budget the spend counts towards (`CloudCostReportBudgetLine`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BudgetLine {
    /// Its name.
    pub name: String,
    /// Its monthly amount.
    pub amount: f64,
    /// What its month came to through the report's last day.
    pub spent: f64,
    /// Its month, "2026-11".
    pub month: String,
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
    /// The budgets the spend counts towards.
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

fn to_lines(shares: &[ComparedShare]) -> Vec<ReportLine> {
    shares
        .iter()
        .map(|share| ReportLine {
            key: share.key.clone(),
            name: service_name(&share.key),
            amount: share.amount,
            previous_amount: share.previous_amount,
        })
        .collect()
}

/// `getCostsUrl`: Costs on exactly the report's days and basis - an
/// account's own Costs for a report of one.
pub fn costs_url(
    dashboard_url: &str,
    report: &StoredReport,
    window: CostWindow,
    basis: &str,
) -> String {
    let (start, last_day) = window.day_texts();
    let base = dashboard_url.trim_end_matches('/');
    let path = match report.cloud_account_id.as_deref() {
        Some(account) if report.scope() == "Account" => {
            format!("/{}/cloud/accounts/{account}/costs", report.project_id)
        }
        _ => format!("/{}/cloud/costs", report.project_id),
    };
    let query: String = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("start", &start)
        .append_pair("end", &last_day)
        .append_pair("basis", basis)
        .finish();
    format!("{base}{path}?{query}")
}

fn store_of(pool: &PgPool) -> PgService {
    PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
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

/// Works out what a report says for one reader (`CloudCostReportBuilder.build`).
pub async fn build(
    sources: Sources<'_>,
    request: BuildRequest<'_>,
) -> Result<ReportContent, AnalyticsApiError> {
    let report = request.report;
    let scope_name = report.scope();
    if matches!(scope_name, "CostView" | "CostGroup") {
        return Err(AnalyticsApiError::BadData(
            VIEW_REPORT_NOT_SERVED.to_string(),
        ));
    }
    let is_account = scope_name == "Account";
    let (window, previous) = report.windows(request.at);
    let basis = match report.cost_basis.as_deref().and_then(Basis::parse) {
        Some(basis) => basis,
        None => project_cost_basis(sources.pool, &report.project_id).await?,
    };
    let caller = caller_reading_as(request.props, sources.pool).await?;
    let reader = CloudCostReader::new(sources.clickhouse, &caller);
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
    let (start, last_day) = window.day_texts();
    let (previous_start, previous_last_day) = previous.day_texts();
    let (other_currencies, converted_currencies) =
        accounts_in_other_currencies(&in_scope, &currency);
    let costs = CostScope {
        cloud_account_ids: if is_account {
            report.cloud_account_id.clone().map(|id| vec![id])
        } else {
            None
        },
        resource_id: None,
        services: None,
        currency: currency.clone(),
        start: window.start_at(),
        end: window.end_at(),
        basis,
    };

    let services =
        read_comparison(&reader, &costs, previous, Dimension::Service, None, None).await?;
    let (rises, falls) = movers(&services, REPORT_MOVERS, mover_minimum(services.total));
    let names = HashMap::new();
    let csv = comparison_csv(
        &services.shares,
        &services.rest,
        &CsvContext {
            dimension: Dimension::Service,
            start: &start,
            last_day: &last_day,
            currency: &currency,
            basis: Some(basis.as_str()),
            tag_key: None,
            names: &names,
        },
        &previous_start,
        &previous_last_day,
    );
    let section = ReportSection {
        kind: "summary".to_string(),
        group_id: None,
        name: if is_account {
            in_scope
                .first()
                .map(|account| account.display_name().to_string())
                .unwrap_or_default()
        } else {
            String::new()
        },
        total: services.total,
        previous_total: services.previous_total,
        rises: to_lines(&rises),
        falls: to_lines(&falls),
        groups: None,
        unallocated: None,
        budgets: read_budgets(
            sources.pool,
            &reader,
            request.props,
            report,
            window,
            &currency,
        )
        .await?,
        unusual_days: read_unusual_days(&reader, &costs, window, &in_scope).await?,
        savings: read_savings(
            sources.pool,
            request.props,
            &report.project_id,
            &in_scope,
            &currency,
        )
        .await?,
        commitments: commitments_of(&in_scope, &currency),
    };
    let csv_file_name = FileName {
        what: "cloud-costs",
        dimension: Some(Dimension::Service),
        tag_key: None,
        view_name: None,
        account_name: if is_account {
            in_scope.first().map(|account| account.name.as_str())
        } else {
            None
        },
        basis: Some(basis.as_str()),
        start: Some(&start),
        last_day: Some(&last_day),
    }
    .to_file_name();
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
        section,
        other_currencies,
        converted_currencies,
        costs_url: costs_url(request.dashboard_url, report, window, basis.as_str()),
        csv,
        csv_file_name,
        read_at: request.at.to_rfc3339_opts(SecondsFormat::Millis, true),
    })
}

/// The budgets the report's spend counts towards - every account's, or the
/// account's - in its currency, each against its month through the
/// report's last day, on the budget's own basis (`readBudgets`).
async fn read_budgets(
    pool: &PgPool,
    reader: &CloudCostReader<'_>,
    props: &InteractionProps,
    report: &StoredReport,
    window: CostWindow,
    currency: &str,
) -> Result<Vec<BudgetLine>, AnalyticsApiError> {
    let table = find_pg_table("CloudBudget").ok_or_else(|| {
        AnalyticsApiError::Internal("CloudBudget missing from Schema-IR".to_string())
    })?;
    let account = report
        .cloud_account_id
        .clone()
        .filter(|_| report.scope() == "Account");
    let mut query = Map::new();
    query.insert("projectId".to_string(), json!(report.project_id));
    query.insert("isEnabled".to_string(), json!(true));
    query.insert("currency".to_string(), json!(currency));
    query.insert(
        "cloudAccountId".to_string(),
        account
            .as_ref()
            .map_or_else(|| json!({"_type": "IsNull"}), |id| json!(id)),
    );
    let select = json!({"_id": true, "name": true, "monthlyAmount": true, "costBasis": true});
    let sort = json!({"name": "ASC"});
    let budgets = store_of(pool)
        .find_by(
            table,
            query,
            select.as_object(),
            sort.as_object(),
            0,
            REPORT_BUDGETS,
            props,
            false,
        )
        .await
        .map_err(refused_by_store)?
        .rows;
    if budgets.is_empty() {
        return Ok(Vec::new());
    }
    let project_basis = project_cost_basis(pool, &report.project_id).await?;
    let month = month_start(window.last_day);
    let mut spent_by_basis: HashMap<Basis, f64> = HashMap::new();
    let mut lines = Vec::new();
    for budget in budgets {
        let basis = Basis::parse(&text_of(&budget, "costBasis")).unwrap_or(project_basis);
        let spent = match spent_by_basis.get(&basis) {
            Some(spent) => *spent,
            None => {
                let spent = reader
                    .total(&CostScope {
                        cloud_account_ids: account.clone().map(|id| vec![id]),
                        resource_id: None,
                        services: None,
                        currency: currency.to_string(),
                        start: day_start(month),
                        end: window.end_at(),
                        basis,
                    })
                    .await?;
                spent_by_basis.insert(basis, spent);
                spent
            }
        };
        lines.push(BudgetLine {
            name: text_of(&budget, "name"),
            amount: number_of(&budget, "monthlyAmount"),
            spent,
            month: day_text(month).chars().take(7).collect(),
            basis: basis.as_str().to_string(),
        });
    }
    Ok(lines)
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
            costs_url("https://example.com/dashboard/", &report, window, "net"),
            "https://example.com/dashboard/p1/cloud/accounts/a1/costs?start=2026-11-30&end=2026-12-06&basis=net"
        );
        let every = StoredReport {
            scope: None,
            ..report
        };
        assert_eq!(
            costs_url("https://example.com/dashboard", &every, window, "amortized"),
            "https://example.com/dashboard/p1/cloud/costs?start=2026-11-30&end=2026-12-06&basis=amortized"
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
}
