//! How much of the clouds' spend and resources carry their required tags, for Cloud > Tags
//! and an account's Tags (Node's `CloudTagCoverageReader`, in `Types/Cloud/CloudTagCoverage`'s
//! shapes), read as the reader may read the accounts:
//!
//! - spend: one read of the costs of the last 30 days, grouped by account and currency,
//!   summing what carries each required tag and what carries every one - each account by its
//!   own required tags;
//! - resources: one read of the listed resources, grouped by account, as PostgreSQL counts
//!   them, never read out row by row;
//! - the trend: the costs by week, and each account's daily count (`CloudTagCoverageDay`),
//!   the last day of each week;
//! - the resources that lack a tag, the costliest first: priced by one read of the costs, or,
//!   where thousands lack one, found by going down the costs from the top; each with its
//!   findings and suggestions, read again as the reader so no name they may not read is shown.

use super::conditions::{
    cost_all_tags_condition, cost_tag_condition, resource_all_tags_condition,
    resource_tag_condition,
};
use super::rules::{rules_for_account, Rule};
use super::suggestions::{find_missing, subjects_by_ids, Missing, Subject};
use chrono::{DateTime, Datelike, Duration, NaiveDate, Utc};
use ou_analytics_api::cloud_cost::accounts::id_text;
use ou_analytics_api::cloud_cost::numbers::{locale_compare, round_cost};
use ou_analytics_api::cloud_cost::reader::json_number;
use ou_analytics_api::cloud_cost::summary::{read_summary_currency, CLOUD_COST_DEFAULT_CURRENCY};
use ou_db_ch::{
    format_clickhouse_datetime, ChParamType, ClickHouseClient, ClickHouseError, ParamOptions,
    QuerySettings, Statement, TimeoutOverflowMode,
};
use ou_db_pg::{
    bind_sqlx_params, find_table, DbError, InteractionProps, ParamBinder, PgService, SqlParam,
};
use ou_model_hooks::js;
use ou_model_hooks::required_tags::normalize_cloud_tag_key;
use serde::{Serialize, Serializer};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// `POST /cloud-required-tag/coverage`, with `{ cloudAccountId }` for one account.
pub const COVERAGE_ROUTE: &str = "/cloud-required-tag/coverage";

/// The days spend coverage is measured over (`CLOUD_TAG_COVERAGE_DAYS`).
pub const COVERAGE_DAYS: i64 = 30;

/// The weeks the trend goes back (`CLOUD_TAG_TREND_WEEKS`).
pub const TREND_WEEKS: i64 = 12;

/// The resources without a required tag listed, the costliest first
/// (`CLOUD_TAG_UNTAGGED_LIMIT`).
pub const UNTAGGED_LIMIT: usize = 50;

/// Up to this many resources without a required tag are read and priced to find the costliest
/// (`CLOUD_TAG_UNTAGGED_PRICED`). Where more lack one, the costliest are looked for among this
/// many of the costliest resources first, then among the next.
pub const UNTAGGED_PRICED: u32 = 2000;

/// The accounts one page reads at most.
const ACCOUNTS_READ: u32 = 1000;

/// The most rows of a read with no other bound (`LIMIT_MAX`).
const LIMIT_MAX: i64 = 10_000;

/// The table the costs are kept in.
const COST_TABLE: &str = "CloudCostV1";

/// A resource's tags, as every PostgreSQL read here names them.
const RESOURCE_TAGS_COLUMN: &str = r#"r."cloudTags""#;

/// `CloudResourceKind.Resource`: what a cloud connection lists.
pub const RESOURCE_KIND: &str = "resource";

/// A figure as JavaScript writes it: a whole number without a decimal point.
fn js_number<S: Serializer>(value: &f64, serializer: S) -> Result<S::Ok, S::Error> {
    if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        // Whole and within JavaScript's safe integers: exact as an integer.
        serializer.serialize_i64(*value as i64)
    } else {
        serializer.serialize_f64(*value)
    }
}

fn js_number_option<S: Serializer>(value: &Option<f64>, serializer: S) -> Result<S::Ok, S::Error> {
    match value {
        Some(value) => js_number(value, serializer),
        None => serializer.serialize_none(),
    }
}

/// A share, worked out from what carries a tag and what could (`CloudTagCoverageCount`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct Count {
    /// What carries it.
    #[serde(serialize_with = "js_number")]
    pub covered: f64,
    /// What could.
    #[serde(serialize_with = "js_number")]
    pub total: f64,
}

/// A share of spend or of resources, whole and by key (`CloudTagCoverageBreakdown`).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Breakdown {
    /// Every required tag.
    pub all: Count,
    /// By the required key in lower case.
    pub by_key: BTreeMap<String, Count>,
}

/// Whether an account's spend could be measured (`CloudTagSpendState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum SpendState {
    /// It was.
    #[serde(rename = "measured")]
    Measured,
    /// No costs read for it in the period.
    #[serde(rename = "no-costs")]
    NoCosts,
    /// AWS, read without its resources: no tags on its costs.
    #[serde(rename = "aws-without-resources")]
    AwsWithoutResources,
}

/// One account's coverage (`CloudTagAccountCoverageJSON`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountCoverage {
    /// Its `CloudAccount` row.
    pub cloud_account_id: String,
    /// Its name.
    pub name: String,
    /// Its cloud.
    pub provider: String,
    /// Its id in its cloud.
    pub account_id: String,
    /// The keys required in it, as written.
    pub keys: Vec<String>,
    /// Whether its spend was measured.
    pub spend_state: SpendState,
    /// The currency its spend is in.
    pub currency: String,
    /// Its spend's share.
    pub spend: Option<Breakdown>,
    /// Its resources' share.
    pub resources: Breakdown,
}

/// Every account together (`CloudTagCoverageJSON.total`).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Total {
    /// Spend in the page's currency.
    pub spend: Option<Breakdown>,
    /// Resources counted.
    pub resources: Breakdown,
}

/// One week of the trend (`CloudTagTrendPointJSON`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TrendPoint {
    /// The week's Monday, "2026-11-16".
    pub week: String,
    /// Its spend's share.
    pub spend: Option<Count>,
    /// Its resources' share.
    pub resources: Option<Count>,
}

/// A resource that lacks a required tag (`CloudTagUntaggedResourceJSON`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Untagged {
    /// Its `CloudResource` row.
    pub cloud_resource_id: String,
    /// Its name, else its id in its cloud.
    pub name: String,
    /// Its cloud.
    pub provider: String,
    /// Its type.
    #[serde(rename = "type")]
    pub resource_type: String,
    /// Its account's `CloudAccount` row.
    pub cloud_account_id: Option<String>,
    /// Its account's name.
    pub account_name: String,
    /// What it cost over the period, when its cloud bills it by name.
    #[serde(serialize_with = "js_number_option")]
    pub spend: Option<f64>,
    /// The currency of `spend`.
    pub currency: String,
    /// What it lacks.
    pub missing: Vec<Missing>,
    /// The code that declares it, when its tags say.
    pub declared_code: Option<String>,
}

/// A required tag as the page names it (`CloudTagRequiredJSON`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RequiredTag {
    /// The key.
    pub key: String,
    /// The values it allows.
    pub allowed_values: Vec<String>,
    /// The `CloudAccount` row it is for; null for every account.
    pub cloud_account_id: Option<String>,
}

/// What Cloud > Tags reads (`CloudTagCoverageJSON`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Coverage {
    /// Whether the project requires any tag.
    pub has_rules: bool,
    /// The required tags the shares are of.
    pub required_tags: Vec<RequiredTag>,
    /// The currency of the spend.
    pub currency: String,
    /// The days spend is measured over.
    pub period_days: i64,
    /// Each account.
    pub accounts: Vec<AccountCoverage>,
    /// Every account together.
    pub total: Total,
    /// The last weeks.
    pub trend: Vec<TrendPoint>,
    /// The resources that lack a required tag, the costliest first.
    pub untagged: Vec<Untagged>,
    /// How many resources lack a required tag, of which `untagged` lists the first.
    pub untagged_count: u64,
}

/// Why coverage could not be read.
#[derive(Debug, thiserror::Error)]
pub enum CoverageError {
    /// The caller may not read what they asked for, or the records' store refused.
    #[error("{0}")]
    Refused(#[from] DbError),
    /// A read of PostgreSQL failed.
    #[error("The records could not be read: {0}")]
    Database(#[from] sqlx::Error),
    /// A read of the costs failed.
    #[error("The costs could not be read: {0}")]
    Costs(#[from] ClickHouseError),
    /// The server has no ClickHouse to read the costs from.
    #[error("The costs could not be read: the server has no ClickHouse.")]
    NoClickHouse,
}

/// An account as the resource reads tell its resources apart (`CloudTagAccountKey`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountKey {
    /// Its cloud.
    pub provider: String,
    /// Its id in its cloud.
    pub account_id: String,
    /// Its `CloudAccount` row.
    pub row_id: String,
}

/// An account a page reads.
#[derive(Debug, Clone, PartialEq)]
struct AccountRow {
    id: String,
    name: String,
    provider: String,
    account_id: String,
    currency: Option<String>,
}

impl AccountRow {
    fn key(&self) -> AccountKey {
        AccountKey {
            provider: self.provider.clone(),
            account_id: self.account_id.clone(),
            row_id: self.id.clone(),
        }
    }
}

/// One account's spend in one currency, as the costs read it.
#[derive(Debug, Clone, Default, PartialEq)]
struct SpendRow {
    account: String,
    currency: String,
    total: f64,
    taggable: f64,
    covered: f64,
    by_rule: Vec<f64>,
}

/// One account's resources, as PostgreSQL counts them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ResourceCount {
    /// Every resource listed.
    pub total: i64,
    /// Those that carry every required tag of their account.
    pub covered: i64,
    /// Those that carry each rule's tag, by the rule's place.
    pub by_rule: Vec<i64>,
}

/// The project's required tags, as the rules read them (`readRules`): the oldest first.
pub async fn read_rules(pool: &PgPool, project_id: Uuid) -> Result<Vec<Rule>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", "tagKey", "allowedValues", "cloudAccountId", "description"
           FROM "CloudRequiredTag"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC, "_id" ASC
           LIMIT $2"#,
    )
    .bind(project_id)
    .bind(LIMIT_MAX)
    .fetch_all(pool)
    .await?;
    let mut rules = Vec::with_capacity(rows.len());
    for row in rows {
        let id: Uuid = row.try_get("_id")?;
        let key = row
            .try_get::<Option<String>, _>("tagKey")?
            .map(|key| js::trim(&key).to_string())
            .unwrap_or_default();
        if key.is_empty() {
            continue;
        }
        let allowed: Option<Value> = row.try_get("allowedValues")?;
        let allowed_values = match allowed {
            Some(Value::Array(values)) => values
                .into_iter()
                .filter_map(|value| match value {
                    Value::String(text) => Some(text),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        };
        let description = row
            .try_get::<Option<String>, _>("description")?
            .map(|text| js::trim(&text).to_string())
            .filter(|text| !text.is_empty());
        rules.push(Rule {
            id: id.to_string(),
            key,
            allowed_values,
            cloud_account_id: row
                .try_get::<Option<Uuid>, _>("cloudAccountId")?
                .map(|id| id.to_string()),
            description,
        });
    }
    Ok(rules)
}

/// `getCloudTagRequiredTagsShown`: the required tags a page names - one account's page, the
/// tags its account requires; every account's, the project's first, then each readable
/// account's own. One account's tags are never named to a reader who may not read the account.
pub fn required_tags_shown(
    rules: &[Rule],
    readable_account_ids: &[String],
    cloud_account_id: Option<&str>,
) -> Vec<RequiredTag> {
    let readable: Vec<String> = readable_account_ids
        .iter()
        .map(|id| id.to_lowercase())
        .collect();
    let shown = |rule: &Rule| RequiredTag {
        key: rule.key.clone(),
        allowed_values: rule.allowed_values.clone(),
        cloud_account_id: rule.cloud_account_id.clone(),
    };
    if let Some(account) = cloud_account_id {
        if !readable.contains(&account.to_lowercase()) {
            return Vec::new();
        }
        return rules_for_account(rules, Some(account))
            .iter()
            .map(shown)
            .collect();
    }
    let project = rules.iter().filter(|rule| rule.cloud_account_id.is_none());
    let accounts = rules.iter().filter(|rule| {
        rule.cloud_account_id
            .as_deref()
            .is_some_and(|id| readable.contains(&id.to_lowercase()))
    });
    project.chain(accounts).map(shown).collect()
}

/// The Monday of a day's week (UTC).
pub fn start_of_week(day: NaiveDate) -> NaiveDate {
    day - Duration::days(i64::from(day.weekday().num_days_from_monday()))
}

/// A day as the costs keep it: "2026-11-02".
fn day_text(day: NaiveDate) -> String {
    day.format("%Y-%m-%d").to_string()
}

fn day_start(day: NaiveDate) -> DateTime<Utc> {
    day.and_hms_opt(0, 0, 0)
        .map(|naive| naive.and_utc())
        .unwrap_or_default()
}

/// `buildCostCoveredCondition`: whether a cost carries every required tag of its own account -
/// each account with tags of its own by those, every other by the project's.
pub fn cost_covered_condition(account_ids: &[String], rules: &[Rule]) -> Statement {
    let project_rules = rules_for_account(rules, None);
    let own: Vec<&String> = account_ids
        .iter()
        .filter(|account| {
            rules.iter().any(|rule| {
                rule.cloud_account_id
                    .as_deref()
                    .unwrap_or_default()
                    .to_lowercase()
                    == account.to_lowercase()
            })
        })
        .collect();
    if own.is_empty() {
        return cost_all_tags_condition(&project_rules);
    }
    let mut statement = Statement::from_sql("multiIf(");
    for account in own {
        statement.push_sql("cloudAccountId = ");
        statement.push_text_param(account, ParamOptions::plain());
        statement.push_sql(", ");
        statement.append(&cost_all_tags_condition(&rules_for_account(
            rules,
            Some(account.as_str()),
        )));
        statement.push_sql(", ");
    }
    statement.append(&cost_all_tags_condition(&project_rules));
    statement.push_sql(")");
    statement
}

/// The costs of the project's accounts over `[start, end)`.
fn cost_where(statement: &mut Statement, project_id: Uuid, account_ids: &[String]) {
    statement.push_sql(" FROM ");
    statement.push_identifier(COST_TABLE);
    statement.push_sql(" WHERE projectId = ");
    statement.push_text_param(&project_id.to_string(), ParamOptions::plain());
    statement.push_sql(" AND has(");
    statement.push_text_array_param(account_ids, ParamOptions::plain());
    statement.push_sql(", cloudAccountId)");
}

fn cost_days(statement: &mut Statement, start: DateTime<Utc>, end: DateTime<Utc>) {
    statement.push_sql(" AND day >= ");
    statement.push_param(ChParamType::DateTime, format_clickhouse_datetime(start));
    statement.push_sql(" AND day < ");
    statement.push_param(ChParamType::DateTime, format_clickhouse_datetime(end));
}

/// `buildSpendStatement`: each account's spend over `[start, end)`, by currency, with what
/// carries each rule's tag and every tag of its account.
pub fn spend_statement(
    project_id: Uuid,
    account_ids: &[String],
    rules: &[Rule],
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Statement {
    let mut statement = Statement::from_sql(
        "SELECT cloudAccountId AS account, currency AS currencyCode, sum(cost) AS total, sumIf(cost, resourceId != '' OR notEmpty(tags)) AS taggable",
    );
    for (index, rule) in rules.iter().enumerate() {
        statement.push_sql(", sumIf(cost, ");
        statement.append(&cost_tag_condition(rule));
        statement.push_sql(&format!(") AS r{index}"));
    }
    statement.push_sql(", sumIf(cost, ");
    statement.append(&cost_covered_condition(account_ids, rules));
    statement.push_sql(") AS covered");
    cost_where(&mut statement, project_id, account_ids);
    cost_days(&mut statement, start, end);
    statement.push_sql(" GROUP BY account, currencyCode");
    statement
}

/// `buildTrendStatement`: the costs by week over `[start, end)` in one currency.
pub fn trend_statement(
    project_id: Uuid,
    account_ids: &[String],
    rules: &[Rule],
    currency: &str,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Statement {
    let mut statement = Statement::from_sql(
        "SELECT toString(toMonday(day)) AS week, sum(cost) AS total, sumIf(cost, ",
    );
    statement.append(&cost_covered_condition(account_ids, rules));
    statement.push_sql(") AS covered");
    cost_where(&mut statement, project_id, account_ids);
    statement.push_sql(" AND currency = ");
    statement.push_text_param(currency, ParamOptions::plain());
    cost_days(&mut statement, start, end);
    statement.push_sql(" GROUP BY week ORDER BY week");
    statement
}

/// `buildResourceSpendStatement`: what each of these resources cost over `[start, end)`.
pub fn resource_spend_statement(
    project_id: Uuid,
    account_ids: &[String],
    resource_keys: &[String],
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Statement {
    let mut statement = Statement::from_sql(
        "SELECT resourceId AS resourceKey, currency AS currencyCode, sum(cost) AS total",
    );
    cost_where(&mut statement, project_id, account_ids);
    statement.push_sql(" AND has(");
    statement.push_text_array_param(resource_keys, ParamOptions::plain());
    statement.push_sql(", resourceId)");
    cost_days(&mut statement, start, end);
    statement.push_sql(" GROUP BY resourceKey, currencyCode");
    statement
}

/// The resources that cost the most over `[start, end)` in one currency, the costliest first:
/// `limit` of them, after the first `offset`.
pub fn costliest_statement(
    project_id: Uuid,
    account_ids: &[String],
    currency: &str,
    (start, end): (DateTime<Utc>, DateTime<Utc>),
    (offset, limit): (u32, u32),
) -> Statement {
    let mut statement = Statement::from_sql("SELECT resourceId AS resourceKey, sum(cost) AS total");
    cost_where(&mut statement, project_id, account_ids);
    statement.push_sql(" AND resourceId != '' AND currency = ");
    statement.push_text_param(currency, ParamOptions::plain());
    cost_days(&mut statement, start, end);
    statement.push_sql(&format!(
        " GROUP BY resourceKey ORDER BY total DESC, resourceKey LIMIT {limit} OFFSET {offset}"
    ));
    statement
}

/// `COST_QUERY_SETTINGS`: a minute at most, then an error - never a part read as the whole.
fn cost_settings() -> QuerySettings {
    QuerySettings {
        max_execution_time_secs: Some(60),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    }
}

async fn query_costs(
    clickhouse: &ClickHouseClient,
    statement: &Statement,
) -> Result<Vec<Value>, ClickHouseError> {
    clickhouse
        .query_statement_json_values(statement, &cost_settings())
        .await
}

fn text(row: &Value, key: &str) -> String {
    match row.get(key) {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

fn read_spend_rows(rows: &[Value], rule_count: usize) -> Vec<SpendRow> {
    rows.iter()
        .map(|row| SpendRow {
            account: text(row, "account"),
            currency: text(row, "currencyCode"),
            total: json_number(row.get("total")),
            taggable: json_number(row.get("taggable")),
            covered: json_number(row.get("covered")),
            by_rule: (0..rule_count)
                .map(|index| json_number(row.get(format!("r{index}").as_str())))
                .collect(),
        })
        .collect()
}

/// `firstParams`: the project, and the accounts' ids in lower case once each.
fn first_params(project_id: Uuid, accounts: &[AccountKey]) -> ParamBinder {
    let mut ids: Vec<String> = Vec::new();
    for account in accounts {
        let id = account.account_id.to_lowercase();
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    let mut params = ParamBinder::new();
    params.push(SqlParam::Uuid(project_id));
    params.push(SqlParam::TextArray(ids));
    params
}

/// `buildResourceCoveredConditionSql`: whether a resource (`r`) carries every required tag of
/// its own account - by account where it has tags of its own, else the project's.
pub fn resource_covered_condition(
    accounts: &[AccountKey],
    rules: &[Rule],
    params: &mut ParamBinder,
) -> String {
    let mut cases = Vec::new();
    for account in accounts {
        let own = rules.iter().any(|rule| {
            rule.cloud_account_id
                .as_deref()
                .unwrap_or_default()
                .to_lowercase()
                == account.row_id.to_lowercase()
        });
        if !own {
            continue;
        }
        let provider = params.push(SqlParam::Text(account.provider.clone()));
        let account_id = params.push(SqlParam::Text(account.account_id.to_lowercase()));
        let condition = resource_all_tags_condition(
            &rules_for_account(rules, Some(account.row_id.as_str())),
            params,
            RESOURCE_TAGS_COLUMN,
        );
        cases.push(format!(
            r#"WHEN r."cloudProvider" = {provider} AND lower(r."cloudAccountId") = {account_id} THEN {condition}"#
        ));
    }
    let default = resource_all_tags_condition(
        &rules_for_account(rules, None),
        params,
        RESOURCE_TAGS_COLUMN,
    );
    if cases.is_empty() {
        default
    } else {
        format!("(CASE {} ELSE {default} END)", cases.join(" "))
    }
}

/// `listedResourcesWhere`: the listed resources of these accounts - `$1` and `$2` the project
/// and the accounts' ids in lower case - and the kind, pushed last.
fn listed_resources_where(params: &mut ParamBinder) -> String {
    let kind = params.push(SqlParam::Text(RESOURCE_KIND.to_string()));
    format!(
        r#"r."projectId" = $1 AND r."deletedAt" IS NULL
        AND COALESCE(r."isArchived", false) = false
        AND r."cloudResourceKind" = {kind}
        AND r."cloudConnectionId" IS NOT NULL
        AND lower(r."cloudAccountId") = ANY($2::text[])"#
    )
}

/// `buildResourceCountSql`: the listed resources of these accounts, counted by account, with
/// what carries each rule's tag and every tag of its account.
pub fn resource_count_sql(
    project_id: Uuid,
    accounts: &[AccountKey],
    rules: &[Rule],
) -> (String, Vec<SqlParam>) {
    let mut params = first_params(project_id, accounts);
    let columns: Vec<String> = rules
        .iter()
        .enumerate()
        .map(|(index, rule)| {
            format!(
                r#"count(*) FILTER (WHERE {})::int AS "r{index}""#,
                resource_tag_condition(rule, &mut params, RESOURCE_TAGS_COLUMN)
            )
        })
        .collect();
    let covered = resource_covered_condition(accounts, rules, &mut params);
    let where_sql = listed_resources_where(&mut params);
    let columns = if columns.is_empty() {
        String::new()
    } else {
        format!(", {}", columns.join(", "))
    };
    let sql = format!(
        r#"SELECT r."cloudProvider" AS "provider", lower(r."cloudAccountId") AS "account", count(*)::int AS "total"{columns}, count(*) FILTER (WHERE {covered})::int AS "covered"
      FROM "CloudResource" r
      WHERE {where_sql}
      GROUP BY 1, 2"#
    );
    (sql, params.into_params())
}

/// `buildUntaggedSql`: the ids of the listed resources of these accounts that lack a required
/// tag of their account, at most `limit`: of all of them, or of those with these cost keys.
pub fn untagged_sql(
    project_id: Uuid,
    accounts: &[AccountKey],
    rules: &[Rule],
    cost_keys: Option<&[String]>,
    limit: u32,
) -> (String, Vec<SqlParam>) {
    let mut params = first_params(project_id, accounts);
    let covered = resource_covered_condition(accounts, rules, &mut params);
    let mut where_sql = listed_resources_where(&mut params);
    if let Some(cost_keys) = cost_keys {
        let keys = cost_keys.iter().map(|key| key.to_lowercase()).collect();
        let keys = params.push(SqlParam::TextArray(keys));
        where_sql.push_str(&format!(
            r#" AND lower(r."providerResourceId") = ANY({keys}::text[])"#
        ));
    }
    let sql = format!(
        r#"SELECT r."_id" AS "id", r."cloudProvider" AS "provider", r."providerResourceId" AS "providerResourceId"
        FROM "CloudResource" r
        WHERE {where_sql} AND NOT {covered}
        LIMIT {}"#,
        limit.max(1)
    );
    (sql, params.into_params())
}

/// The accounts' resources counted, by `<provider>|<account id in lower case>`.
pub async fn count_resources(
    pool: &PgPool,
    project_id: Uuid,
    accounts: &[AccountKey],
    rules: &[Rule],
) -> Result<BTreeMap<String, ResourceCount>, sqlx::Error> {
    let (sql, params) = resource_count_sql(project_id, accounts, rules);
    let rows = bind_sqlx_params(sqlx::query(sqlx::AssertSqlSafe(sql)), &params)
        .fetch_all(pool)
        .await?;
    let mut counts = BTreeMap::new();
    for row in rows {
        let count = |column: &str| -> Result<i64, sqlx::Error> {
            Ok(i64::from(
                row.try_get::<Option<i32>, _>(column)?.unwrap_or(0),
            ))
        };
        let mut by_rule = Vec::with_capacity(rules.len());
        for index in 0..rules.len() {
            by_rule.push(count(&format!("r{index}"))?);
        }
        let provider: Option<String> = row.try_get("provider")?;
        let account: Option<String> = row.try_get("account")?;
        counts.insert(
            format!(
                "{}|{}",
                provider.unwrap_or_default(),
                account.unwrap_or_default()
            ),
            ResourceCount {
                total: count("total")?,
                covered: count("covered")?,
                by_rule,
            },
        );
    }
    Ok(counts)
}

/// `getMostCommonCloudCurrency`: the currency most accounts are in, the alphabetically first
/// of a tie, US dollars with none.
fn most_common_currency(accounts: &[AccountRow]) -> String {
    let mut counts: Vec<(String, u64)> = Vec::new();
    for currency in accounts
        .iter()
        .filter_map(|account| account.currency.as_ref())
    {
        match counts.iter_mut().find(|(seen, _)| seen == currency) {
            Some(entry) => entry.1 += 1,
            None => counts.push((currency.clone(), 1)),
        }
    }
    counts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| locale_compare(&a.0, &b.0)));
    counts.into_iter().next().map_or_else(
        || CLOUD_COST_DEFAULT_CURRENCY.to_string(),
        |(currency, _)| currency,
    )
}

/// The project's accounts the caller may read - every count is of these only - and, when
/// asked, only the one.
async fn readable_accounts(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    cloud_account_id: Option<Uuid>,
    props: &InteractionProps,
) -> Result<Vec<AccountRow>, CoverageError> {
    let table = find_table("CloudAccount")
        .ok_or_else(|| DbError::Database("CloudAccount missing from Schema-IR".to_string()))?;
    let mut query = Map::new();
    query.insert("projectId".to_string(), json!(project_id.to_string()));
    if let Some(account) = cloud_account_id {
        query.insert("_id".to_string(), json!(account.to_string()));
    }
    let select = json!({"_id": true});
    let found = service
        .find_by(
            table,
            query,
            select.as_object(),
            None,
            0,
            ACCOUNTS_READ,
            props,
            false,
        )
        .await?;
    let ids: Vec<Uuid> = found
        .rows
        .iter()
        .filter_map(|row| id_text(row.get("_id")))
        .filter_map(|id| Uuid::parse_str(&id).ok())
        .collect();
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows = sqlx::query(
        r#"SELECT "_id", "name", "provider", "accountId", "costSummary" FROM "CloudAccount"
           WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC, "_id" ASC"#,
    )
    .bind(project_id)
    .bind(&ids)
    .fetch_all(pool)
    .await?;
    let mut accounts = Vec::with_capacity(rows.len());
    for row in rows {
        let account_id = row
            .try_get::<Option<String>, _>("accountId")?
            .unwrap_or_default();
        if account_id.is_empty() {
            continue;
        }
        let name = row
            .try_get::<Option<String>, _>("name")?
            .unwrap_or_default();
        let summary: Option<Value> = row.try_get("costSummary")?;
        let id: Uuid = row.try_get("_id")?;
        accounts.push(AccountRow {
            id: id.to_string(),
            name: js::trim(if name.is_empty() { &account_id } else { &name }).to_string(),
            provider: row
                .try_get::<Option<String>, _>("provider")?
                .unwrap_or_default(),
            account_id: js::trim(&account_id).to_string(),
            currency: read_summary_currency(summary.as_ref()).map(|summary| summary.currency),
        });
    }
    Ok(accounts)
}

fn round_breakdown(breakdown: &Breakdown) -> Breakdown {
    Breakdown {
        all: Count {
            covered: round_cost(breakdown.all.covered),
            total: round_cost(breakdown.all.total),
        },
        by_key: breakdown
            .by_key
            .iter()
            .map(|(key, count)| {
                (
                    key.clone(),
                    Count {
                        covered: round_cost(count.covered),
                        total: round_cost(count.total),
                    },
                )
            })
            .collect(),
    }
}

fn add(target: &mut BTreeMap<String, Count>, key: &str, count: Count) {
    let entry = target.entry(key.to_string()).or_default();
    entry.covered += count.covered;
    entry.total += count.total;
}

/// `read`: what Cloud > Tags (and, with `cloud_account_id`, an account's Tags) shows, read as
/// `props` may read the accounts and the resources.
pub async fn read(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    service: &PgService,
    project_id: Uuid,
    cloud_account_id: Option<Uuid>,
    props: &InteractionProps,
    now: DateTime<Utc>,
) -> Result<Coverage, CoverageError> {
    let rules = read_rules(pool, project_id).await?;
    let accounts = readable_accounts(pool, service, project_id, cloud_account_id, props).await?;
    let currency = most_common_currency(&accounts);
    let account_ids: Vec<String> = accounts.iter().map(|account| account.id.clone()).collect();
    let empty = Coverage {
        has_rules: !rules.is_empty(),
        required_tags: required_tags_shown(
            &rules,
            &account_ids,
            cloud_account_id.map(|id| id.to_string()).as_deref(),
        ),
        currency: currency.clone(),
        period_days: COVERAGE_DAYS,
        accounts: Vec::new(),
        total: Total::default(),
        trend: Vec::new(),
        untagged: Vec::new(),
        untagged_count: 0,
    };
    if rules.is_empty() || accounts.is_empty() {
        return Ok(empty);
    }
    let clickhouse = clickhouse.ok_or(CoverageError::NoClickHouse)?;
    let today = now.date_naive();
    let end = day_start(today + Duration::days(1));
    let start = end - Duration::days(COVERAGE_DAYS);
    let keys: Vec<AccountKey> = accounts.iter().map(AccountRow::key).collect();
    let spend_rows = read_spend_rows(
        &query_costs(
            clickhouse,
            &spend_statement(project_id, &account_ids, &rules, start, end),
        )
        .await?,
        rules.len(),
    );
    let resource_rows = count_resources(pool, project_id, &keys, &rules).await?;
    let index_of = |rule: &Rule| rules.iter().position(|candidate| candidate.id == rule.id);

    let mut result = empty;
    let mut total_spend = Breakdown::default();
    let mut total_resources = Breakdown::default();
    let mut any_measured = false;
    let mut measured_accounts: Vec<String> = Vec::new();
    for account in &accounts {
        let account_rules = rules_for_account(&rules, Some(account.id.as_str()));
        // Its spend in its own main currency.
        let mut own: Vec<&SpendRow> = spend_rows
            .iter()
            .filter(|row| row.account == account.id)
            .collect();
        own.sort_by(|a, b| {
            b.total
                .partial_cmp(&a.total)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        let main = own.first().copied();
        let mut spend_state = SpendState::NoCosts;
        let mut spend: Option<Breakdown> = None;
        if let Some(main) = main.filter(|main| main.total > 0.0) {
            if account.provider == "aws" && main.taggable <= 0.0 {
                spend_state = SpendState::AwsWithoutResources;
            } else {
                spend_state = SpendState::Measured;
                let mut breakdown = Breakdown {
                    all: Count {
                        covered: main.covered,
                        total: main.total,
                    },
                    by_key: BTreeMap::new(),
                };
                for rule in &account_rules {
                    let covered = index_of(rule)
                        .and_then(|index| main.by_rule.get(index))
                        .copied()
                        .unwrap_or(0.0);
                    breakdown.by_key.insert(
                        normalize_cloud_tag_key(&rule.key),
                        Count {
                            covered,
                            total: main.total,
                        },
                    );
                }
                if main.currency == currency {
                    any_measured = true;
                    measured_accounts.push(account.id.clone());
                    total_spend.all.covered += main.covered;
                    total_spend.all.total += main.total;
                    for (key, count) in &breakdown.by_key {
                        add(&mut total_spend.by_key, key, *count);
                    }
                }
                spend = Some(breakdown);
            }
        }
        let counted = resource_rows.get(&format!(
            "{}|{}",
            account.provider,
            account.account_id.to_lowercase()
        ));
        let counted_total = counted.map_or(0, |counted| counted.total) as f64;
        let mut resources = Breakdown {
            all: Count {
                covered: counted.map_or(0, |counted| counted.covered) as f64,
                total: counted_total,
            },
            by_key: BTreeMap::new(),
        };
        for rule in &account_rules {
            let covered = counted
                .and_then(|counted| index_of(rule).and_then(|index| counted.by_rule.get(index)))
                .copied()
                .unwrap_or(0) as f64;
            resources.by_key.insert(
                normalize_cloud_tag_key(&rule.key),
                Count {
                    covered,
                    total: counted_total,
                },
            );
        }
        total_resources.all.covered += resources.all.covered;
        total_resources.all.total += resources.all.total;
        for (key, count) in &resources.by_key {
            add(&mut total_resources.by_key, key, *count);
        }
        result.accounts.push(AccountCoverage {
            cloud_account_id: account.id.clone(),
            name: account.name.clone(),
            provider: account.provider.clone(),
            account_id: account.account_id.clone(),
            keys: account_rules.iter().map(|rule| rule.key.clone()).collect(),
            spend_state,
            currency: main
                .map(|main| main.currency.clone())
                .filter(|currency| !currency.is_empty())
                .unwrap_or_else(|| currency.clone()),
            spend: spend.as_ref().map(round_breakdown),
            resources,
        });
    }
    result.total = Total {
        spend: any_measured.then(|| round_breakdown(&total_spend)),
        resources: total_resources,
    };
    let counted_untagged: f64 = result
        .accounts
        .iter()
        .map(|account| account.resources.all.total - account.resources.all.covered)
        .sum();
    result.trend = read_trend(
        pool,
        clickhouse,
        project_id,
        &account_ids,
        &measured_accounts,
        &rules,
        &currency,
        today,
    )
    .await?;
    let (untagged, count) = read_untagged(
        pool,
        clickhouse,
        service,
        project_id,
        &accounts,
        &rules,
        &currency,
        (start, end),
        props,
        counted_untagged,
    )
    .await?;
    result.untagged = untagged;
    result.untagged_count = count;
    Ok(result)
}

/// `readTrend`: each of the last 12 weeks - the spend of the accounts whose spend is measured,
/// and every account's resources on the last day of the week counted.
#[allow(clippy::too_many_arguments)]
async fn read_trend(
    pool: &PgPool,
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    account_ids: &[String],
    measured_account_ids: &[String],
    rules: &[Rule],
    currency: &str,
    today: NaiveDate,
) -> Result<Vec<TrendPoint>, CoverageError> {
    let end = day_start(today + Duration::days(1));
    let first_week = start_of_week(today) - Duration::days(7 * (TREND_WEEKS - 1));
    let start = day_start(first_week);
    let mut points: Vec<TrendPoint> = (0..TREND_WEEKS)
        .map(|week| TrendPoint {
            week: day_text(first_week + Duration::days(week * 7)),
            spend: None,
            resources: None,
        })
        .collect();
    if !measured_account_ids.is_empty() {
        let rows = query_costs(
            clickhouse,
            &trend_statement(
                project_id,
                measured_account_ids,
                rules,
                currency,
                start,
                end,
            ),
        )
        .await?;
        for row in rows {
            let week: String = text(&row, "week").chars().take(10).collect();
            if let Some(point) = points.iter_mut().find(|point| point.week == week) {
                point.spend = Some(Count {
                    covered: round_cost(json_number(row.get("covered"))),
                    total: round_cost(json_number(row.get("total"))),
                });
            }
        }
    }
    let ids: Vec<Uuid> = account_ids
        .iter()
        .filter_map(|id| Uuid::parse_str(id).ok())
        .collect();
    let days = sqlx::query(
        r#"SELECT "cloudAccountId", "day", "resourceCount", "coveredCount" FROM "CloudTagCoverageDay"
           WHERE "projectId" = $1 AND "cloudAccountId" = ANY($2) AND "day" >= $3 AND "deletedAt" IS NULL
           ORDER BY "day" ASC, "_id" ASC
           LIMIT $4"#,
    )
    .bind(project_id)
    .bind(&ids)
    .bind(start)
    .bind(LIMIT_MAX)
    .fetch_all(pool)
    .await?;
    // Each account's last count of each week: sorted by day, a later one replaces an earlier.
    let mut last_of_week: Vec<(String, (i64, i64))> = Vec::new();
    for row in days {
        let account: Uuid = row.try_get("cloudAccountId")?;
        let day: DateTime<Utc> = row.try_get("day")?;
        let covered = i64::from(row.try_get::<Option<i32>, _>("coveredCount")?.unwrap_or(0));
        let total = i64::from(row.try_get::<Option<i32>, _>("resourceCount")?.unwrap_or(0));
        let key = format!("{}|{account}", day_text(start_of_week(day.date_naive())));
        match last_of_week.iter_mut().find(|(seen, _)| *seen == key) {
            Some(entry) => entry.1 = (covered, total),
            None => last_of_week.push((key, (covered, total))),
        }
    }
    for (key, (covered, total)) in last_of_week {
        let week = key.split('|').next().unwrap_or_default();
        if let Some(point) = points.iter_mut().find(|point| point.week == week) {
            let before = point.resources.unwrap_or_default();
            point.resources = Some(Count {
                covered: before.covered + covered as f64,
                total: before.total + total as f64,
            });
        }
    }
    Ok(points)
}

/// `getCloudCostResourceKey`: how a resource's costs are kept apart - an Azure id in lower
/// case, any other as its cloud writes it.
fn cost_resource_key(provider: &str, provider_resource_id: &str) -> String {
    let id = js::trim(provider_resource_id);
    if provider.to_lowercase() == "azure" {
        id.to_lowercase()
    } else {
        id.to_string()
    }
}

/// A resource that lacks a required tag, how the costs name it, and what it cost over the
/// period in the page's currency.
struct Priced {
    id: Uuid,
    cost_key: String,
    spend: Option<f64>,
}

/// What [`untagged_sql`] finds, not priced yet.
async fn untagged_rows(
    pool: &PgPool,
    (sql, params): (String, Vec<SqlParam>),
) -> Result<Vec<Priced>, sqlx::Error> {
    let rows = bind_sqlx_params(sqlx::query(sqlx::AssertSqlSafe(sql)), &params)
        .fetch_all(pool)
        .await?;
    rows.iter()
        .map(|row| {
            let provider: Option<String> = row.try_get("provider")?;
            let id_in_cloud: Option<String> = row.try_get("providerResourceId")?;
            Ok(Priced {
                id: row.try_get("id")?,
                cost_key: cost_resource_key(
                    &provider.unwrap_or_default(),
                    &id_in_cloud.unwrap_or_default(),
                ),
                spend: None,
            })
        })
        .collect()
}

/// The resources that lack a required tag, each with what it cost.
async fn all_untagged(
    pool: &PgPool,
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    accounts: &[AccountRow],
    rules: &[Rule],
    currency: &str,
    (start, end): (DateTime<Utc>, DateTime<Utc>),
) -> Result<Vec<Priced>, CoverageError> {
    let keys: Vec<AccountKey> = accounts.iter().map(AccountRow::key).collect();
    let sql = untagged_sql(project_id, &keys, rules, None, UNTAGGED_PRICED);
    let mut found = untagged_rows(pool, sql).await?;
    let cost_keys: BTreeSet<&String> = found
        .iter()
        .map(|resource| &resource.cost_key)
        .filter(|key| !key.is_empty())
        .collect();
    let cost_keys: Vec<String> = cost_keys.into_iter().cloned().collect();
    if cost_keys.is_empty() {
        return Ok(found);
    }
    let account_ids: Vec<String> = accounts.iter().map(|account| account.id.clone()).collect();
    let statement = resource_spend_statement(project_id, &account_ids, &cost_keys, start, end);
    let mut spend_by_key: BTreeMap<String, f64> = BTreeMap::new();
    for row in query_costs(clickhouse, &statement).await? {
        if text(&row, "currencyCode") == currency {
            *spend_by_key.entry(text(&row, "resourceKey")).or_default() +=
                json_number(row.get("total"));
        }
    }
    for resource in &mut found {
        resource.spend = spend_by_key.get(&resource.cost_key).copied();
    }
    Ok(found)
}

/// Of thousands of resources that lack a required tag, the costliest. The database names them
/// in no order, so the costs are gone down from the top until enough of them lack a tag to fill
/// the list. Where too few of those that cost anything do, some that cost nothing follow.
async fn costliest_untagged(
    pool: &PgPool,
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    accounts: &[AccountRow],
    rules: &[Rule],
    currency: &str,
    period: (DateTime<Utc>, DateTime<Utc>),
) -> Result<Vec<Priced>, CoverageError> {
    let keys: Vec<AccountKey> = accounts.iter().map(AccountRow::key).collect();
    let account_ids: Vec<String> = accounts.iter().map(|account| account.id.clone()).collect();
    let mut found: Vec<Priced> = Vec::new();
    let (mut offset, mut limit) = (0, UNTAGGED_PRICED);
    loop {
        let statement =
            costliest_statement(project_id, &account_ids, currency, period, (offset, limit));
        let costs: BTreeMap<String, f64> = query_costs(clickhouse, &statement)
            .await?
            .iter()
            .map(|row| (text(row, "resourceKey"), json_number(row.get("total"))))
            .collect();
        let cost_keys: Vec<String> = costs.keys().cloned().collect();
        let sql = untagged_sql(project_id, &keys, rules, Some(&cost_keys), limit);
        for mut resource in untagged_rows(pool, sql).await? {
            resource.spend = costs.get(&resource.cost_key).copied();
            if resource.spend.is_some() {
                found.push(resource);
            }
        }
        if found.len() >= UNTAGGED_LIMIT * 2 {
            return Ok(found);
        }
        if costs.len() < limit as usize {
            break;
        }
        // The next look takes in twice as many: a few looks, however many resources cost money.
        offset += limit;
        limit = limit.saturating_mul(2);
    }
    let known: BTreeSet<Uuid> = found.iter().map(|resource| resource.id).collect();
    let sql = untagged_sql(project_id, &keys, rules, None, UNTAGGED_PRICED);
    let others = untagged_rows(pool, sql).await?;
    found.extend(
        others
            .into_iter()
            .filter(|resource| !known.contains(&resource.id)),
    );
    Ok(found)
}

/// `readUntagged`: the resources that lack a required tag, the costliest over the period
/// first, each with what it lacks and what to put there; and how many lack one.
#[allow(clippy::too_many_arguments)]
async fn read_untagged(
    pool: &PgPool,
    clickhouse: &ClickHouseClient,
    service: &PgService,
    project_id: Uuid,
    accounts: &[AccountRow],
    rules: &[Rule],
    currency: &str,
    period: (DateTime<Utc>, DateTime<Utc>),
    props: &InteractionProps,
    counted_untagged: f64,
) -> Result<(Vec<Untagged>, u64), CoverageError> {
    if counted_untagged <= 0.0 {
        return Ok((Vec::new(), 0));
    }
    let count = counted_untagged as u64;
    let mut found = if counted_untagged > f64::from(UNTAGGED_PRICED) {
        costliest_untagged(
            pool, clickhouse, project_id, accounts, rules, currency, period,
        )
        .await?
    } else {
        all_untagged(
            pool, clickhouse, project_id, accounts, rules, currency, period,
        )
        .await?
    };
    if found.is_empty() {
        return Ok((Vec::new(), 0));
    }
    // The costliest first; those with no cost read after them, each in its first order.
    found.sort_by(|a, b| {
        let spend_a = a.spend.unwrap_or(-1.0);
        let spend_b = b.spend.unwrap_or(-1.0);
        spend_b
            .partial_cmp(&spend_a)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    found.truncate(UNTAGGED_LIMIT * 2);
    let spend_by_id: BTreeMap<Uuid, f64> = found
        .iter()
        .filter_map(|resource| Some((resource.id, resource.spend?)))
        .collect();
    // Read again as the reader: a name they may not read is never shown.
    let wanted: Vec<Uuid> = found.iter().map(|resource| resource.id).collect();
    let readable = readable_resource_ids(service, project_id, &wanted, props).await?;
    let readable_ids: Vec<Uuid> = wanted
        .iter()
        .filter(|id| readable.contains(id))
        .copied()
        .collect();
    let subjects = subjects_by_ids(pool, project_id, &readable_ids).await?;
    let ordered: Vec<Subject> = readable_ids
        .iter()
        .filter_map(|id| subjects.iter().find(|subject| subject.id == *id).cloned())
        .take(UNTAGGED_LIMIT)
        .collect();
    let account_of = |subject: &Subject| {
        accounts.iter().find(|account| {
            account.provider == subject.provider
                && account.account_id.to_lowercase() == subject.account_id.to_lowercase()
        })
    };
    let findings = find_missing(pool, project_id, ordered, |subject| {
        rules_for_account(
            rules,
            account_of(subject).map(|account| account.id.as_str()),
        )
    })
    .await?;
    let list = findings
        .into_iter()
        .map(|entry| {
            let account = account_of(&entry.subject);
            let spend = spend_by_id.get(&entry.subject.id).copied().map(round_cost);
            Untagged {
                cloud_resource_id: entry.subject.id.to_string(),
                name: if entry.subject.name.is_empty() {
                    entry.subject.provider_resource_id.clone()
                } else {
                    entry.subject.name.clone()
                },
                provider: entry.subject.provider.clone(),
                resource_type: entry.subject.resource_type.clone(),
                cloud_account_id: account.map(|account| account.id.clone()),
                account_name: account.map_or_else(
                    || entry.subject.account_id.clone(),
                    |account| account.name.clone(),
                ),
                spend,
                currency: currency.to_string(),
                missing: entry.missing,
                declared_code: entry.declared_code,
            }
        })
        .collect();
    // Every one of them is counted: the list names the first.
    Ok((list, count))
}

/// Of these resources, those the caller may read.
async fn readable_resource_ids(
    service: &PgService,
    project_id: Uuid,
    ids: &[Uuid],
    props: &InteractionProps,
) -> Result<Vec<Uuid>, CoverageError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let table = find_table("CloudResource")
        .ok_or_else(|| DbError::Database("CloudResource missing from Schema-IR".to_string()))?;
    let mut query = Map::new();
    query.insert("projectId".to_string(), json!(project_id.to_string()));
    query.insert(
        "_id".to_string(),
        json!({"_type": "Includes", "value": ids.iter().map(Uuid::to_string).collect::<Vec<_>>()}),
    );
    let select = json!({"_id": true});
    let limit = u32::try_from(ids.len()).unwrap_or(u32::MAX);
    let found = service
        .find_by(
            table,
            query,
            select.as_object(),
            None,
            0,
            limit,
            props,
            false,
        )
        .await?;
    Ok(found
        .rows
        .iter()
        .filter_map(|row| id_text(row.get("_id")))
        .filter_map(|id| Uuid::parse_str(&id).ok())
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(id: &str, key: &str, account: Option<&str>) -> Rule {
        Rule {
            id: id.to_string(),
            key: key.to_string(),
            allowed_values: Vec::new(),
            cloud_account_id: account.map(str::to_string),
            description: None,
        }
    }

    #[test]
    fn an_account_s_tags_are_named_only_to_who_may_read_it() {
        let rules = vec![
            rule("1", "team", None),
            rule("2", "owner", Some("acc-a")),
            rule("3", "env", Some("acc-b")),
        ];
        let keys = |shown: Vec<RequiredTag>| -> Vec<String> {
            shown.into_iter().map(|tag| tag.key).collect()
        };
        assert_eq!(
            keys(required_tags_shown(&rules, &["ACC-A".to_string()], None)),
            ["team", "owner"]
        );
        assert_eq!(
            keys(required_tags_shown(
                &rules,
                &["acc-a".to_string()],
                Some("acc-a")
            )),
            ["owner", "team"]
        );
        assert!(required_tags_shown(&rules, &[], Some("acc-b")).is_empty());
    }

    #[test]
    fn each_account_with_tags_of_its_own_is_counted_by_those() {
        let rules = vec![rule("1", "team", None), rule("2", "env", Some("acc-a"))];
        let statement = cost_covered_condition(&["acc-a".to_string(), "acc-b".to_string()], &rules);
        assert!(
            statement.sql.starts_with("multiIf(cloudAccountId = "),
            "{}",
            statement.sql
        );
        assert_eq!(
            cost_covered_condition(&["acc-b".to_string()], &rules)
                .sql
                .matches("arrayExists")
                .count(),
            1
        );
        let accounts = vec![AccountKey {
            provider: "aws".to_string(),
            account_id: "1111".to_string(),
            row_id: "acc-a".to_string(),
        }];
        let (sql, params) = resource_count_sql(Uuid::nil(), &accounts, &rules);
        assert!(
            sql.contains(r#"AS "r0""#) && sql.contains(r#"AS "r1""#),
            "{sql}"
        );
        assert!(sql.contains("(CASE WHEN r.\"cloudProvider\" = "), "{sql}");
        assert_eq!(
            params.last(),
            Some(&SqlParam::Text(RESOURCE_KIND.to_string()))
        );
        let (sql, _) = untagged_sql(Uuid::nil(), &accounts, &rules, None, 0);
        assert!(sql.trim_end().ends_with("LIMIT 1"), "{sql}");
    }

    #[test]
    fn a_week_starts_on_its_monday_and_figures_are_written_as_javascript_writes_them() {
        let day = NaiveDate::from_ymd_opt(2026, 12, 16).unwrap_or_default();
        assert_eq!(day_text(start_of_week(day)), "2026-12-14");
        let sunday = NaiveDate::from_ymd_opt(2026, 12, 20).unwrap_or_default();
        assert_eq!(day_text(start_of_week(sunday)), "2026-12-14");
        let written = serde_json::to_value(Count {
            covered: 3.0,
            total: 12.5,
        })
        .unwrap_or_default();
        assert_eq!(written, json!({"covered": 3, "total": 12.5}));
    }
}
