//! What a budget's scope cost, read from ClickHouse's `CloudCostV1` as Node's
//! `CloudBudgetSpendReader` reads it: by day, by month, by day and service, and the services
//! that cost the most - every account of the project, one account, or the costs a filter's
//! rules match, in the budget's currency and on its basis.
//!
//! A read that fails is an error, never zero: the budget it was for is not written.

use super::budget::BudgetScope;
use super::costs::{is_usd, CostBasis, DailyServiceTotals, DailyTotals};
use super::rules::{
    rules_predicate, Facts, PlatformResourceRow, Rule, FACTS_PER_READ, RESOURCE_HASH_SQL,
};
use super::words::{locale_order, round_cents};
use chrono::{NaiveDate, NaiveTime, TimeZone, Utc};
use ou_analytics_api::cloud_cost::platforms::CLOUD_PLATFORM_ALL_BILLED_SERVICES;
use ou_db_ch::{
    format_clickhouse_datetime, ChParamType, ClickHouseClient, ParamOptions, QuerySettings,
    Statement,
};
use ou_model_hooks::js;
use serde_json::Value;
use std::collections::BTreeMap;
use uuid::Uuid;

/// The most days a budget reads by the day (`CLOUD_COST_ALLOCATION_MAX_DAYS_BY_DAY`).
pub const MAX_DAYS_BY_DAY: i64 = 93;

/// The table the costs are kept in.
const COST_TABLE: &str = "CloudCostV1";

/// The most billed resources of the App Platforms services one read finds an app's in.
const PLATFORM_ROWS_PER_READ: i64 = 50_000;

/// What a budget's reads count (`CloudBudgetScopeRead`), with the facts its filter reads.
#[derive(Debug, Clone)]
pub struct ScopeRead {
    /// The budget's project.
    pub project_id: Uuid,
    /// What it counts.
    pub scope: BudgetScope,
    /// Its account, of an account budget.
    pub cloud_account_id: Option<Uuid>,
    /// Its filter's rules, of a filter budget.
    pub rules: Vec<Rule>,
    /// What the rules read beyond a cost's own columns.
    pub facts: Facts,
    /// Its currency, upper case.
    pub currency: String,
    /// The basis its costs are on.
    pub basis: CostBasis,
    /// What the person asking may read of the costs (`CloudCostService.getScopedWhere`):
    /// ` AND ...` conditions, or `None` for the server's own reads.
    pub caller: Option<Statement>,
}

/// A read of costs that failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CostReadError(pub String);

impl std::fmt::Display for CostReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for CostReadError {}

/// One part of a read: the facts of the resources whose hash starts with some characters.
#[derive(Debug, Clone)]
struct Part {
    facts: Facts,
    partition: Option<Statement>,
}

impl ScopeRead {
    /// The rule groups of the read: the filter's one group, or none.
    fn is_filter(&self) -> bool {
        self.scope == BudgetScope::Filter
    }

    /// The group the read counts: 1 of a filter, 0 (every cost) otherwise.
    fn group_number(&self) -> u32 {
        u32::from(self.is_filter())
    }

    /// `CloudCostAllocation.partition`: the read in parts small enough to send each part's
    /// facts with it.
    fn parts(&self) -> Vec<Part> {
        let count = self.facts.resource_hashes.len();
        if count <= FACTS_PER_READ {
            return vec![Part {
                facts: self.facts.clone(),
                partition: None,
            }];
        }
        let mut parts = 2usize;
        while parts < 16 && count / parts > FACTS_PER_READ {
            parts *= 2;
        }
        let digits: Vec<char> = "0123456789ABCDEF".chars().collect();
        (0..parts)
            .map(|part| {
                let own: Vec<String> = digits
                    .iter()
                    .enumerate()
                    .filter(|(index, _)| index % parts == part)
                    .map(|(_, digit)| digit.to_string())
                    .collect();
                let mut facts = self.facts.clone();
                facts.resource_hashes.clear();
                facts.resource_classes.clear();
                for (hash, class) in self
                    .facts
                    .resource_hashes
                    .iter()
                    .zip(self.facts.resource_classes.iter())
                {
                    let first = hash
                        .chars()
                        .next()
                        .map(|c| c.to_string())
                        .unwrap_or_default();
                    if own.contains(&first) {
                        facts.resource_hashes.push(hash.clone());
                        facts.resource_classes.push(*class);
                    }
                }
                let mut partition = Statement::new();
                partition.push_sql("has(");
                partition.push_text_array_param(&own, ParamOptions::plain());
                partition.push_sql(&format!(", left({RESOURCE_HASH_SQL}, 1))"));
                Part {
                    facts,
                    partition: Some(partition),
                }
            })
            .collect()
    }

    /// `groupNumberExpression`: which group a cost falls in - the filter's (1) when its rules
    /// match it, none (0) otherwise; every cost is group 0 where there is no filter.
    fn group_number_expression(&self, facts: &Facts) -> Statement {
        let mut expression = Statement::new();
        if !self.is_filter() || self.rules.is_empty() {
            expression.push_sql("toUInt32(0)");
            return expression;
        }
        expression
            .push_sql("multiIf(")
            .append(&rules_predicate(&self.rules, facts))
            .push_sql(", toUInt32(1), toUInt32(0))");
        expression
    }

    /// The costs of the budget's project, currency and account over the days read.
    fn scoped_where(&self, start: NaiveDate, last_day: NaiveDate) -> Statement {
        let mut statement = Statement::new();
        statement.push_sql(" AND projectId = ");
        statement.push_text_param(&self.project_id.to_string(), ParamOptions::plain());
        if !is_usd(&self.currency) {
            statement.push_sql(" AND currency = ");
            statement.push_text_param(&self.currency, ParamOptions::plain());
        }
        statement.push_sql(" AND day >= ");
        statement.push_param(ChParamType::DateTime, day_start(start));
        statement.push_sql(" AND day <= ");
        statement.push_param(ChParamType::DateTime, day_start(last_day));
        if self.scope == BudgetScope::Account {
            if let Some(account) = self.cloud_account_id {
                statement.push_sql(" AND cloudAccountId = ");
                statement.push_text_param(&account.to_string(), ParamOptions::plain());
            }
        }
        if let Some(caller) = &self.caller {
            statement.append(caller);
        }
        statement
    }

    /// `sourceStatement`: each cost of the read, with what its rules read of it, split among
    /// the teams that own its resource where a rule asks about owners.
    fn source_statement(
        &self,
        facts: &Facts,
        start: NaiveDate,
        last_day: NaiveDate,
        partition: Option<&Statement>,
    ) -> Statement {
        let mut statement = Statement::new();
        statement.push_sql("SELECT day, ");
        statement.push_identifier(self.basis.column_for(&self.currency));
        statement.push_sql(
            " AS spend, cloudAccountId, provider, accountId, service, region, resourceId, tags",
        );
        if !facts.resource_hashes.is_empty() || facts.splits_by_owner {
            let hashes = if facts.resource_hashes.is_empty() {
                vec![String::new()]
            } else {
                facts.resource_hashes.clone()
            };
            let classes: Vec<String> = if facts.resource_hashes.is_empty() {
                vec!["0".to_string()]
            } else {
                facts.resource_classes.iter().map(u32::to_string).collect()
            };
            statement.push_sql(&format!(", toInt32OrZero(transform({RESOURCE_HASH_SQL}, "));
            statement.push_text_array_param(&hashes, ParamOptions::hex());
            statement.push_sql(", ");
            statement.push_text_array_param(&classes, ParamOptions::hex());
            statement.push_sql(", '0')) AS factClass");
        } else {
            statement.push_sql(", toInt32(0) AS factClass");
        }
        if facts.splits_by_owner && !facts.class_owners.is_empty() {
            let mut owners = vec![String::new()];
            owners.extend(facts.class_owners.iter().cloned());
            statement.push_sql(", arrayFilter(x -> x != '', splitByChar(',', arrayElement(");
            statement.push_text_array_param(&owners, ParamOptions::hex());
            statement.push_sql(
                ", factClass + 1))) AS owners, arrayJoin(if(empty(owners), [''], owners)) AS ownerTeam, if(empty(owners), 1.0, 1.0 / length(owners)) AS weight",
            );
        } else {
            statement.push_sql(", '' AS ownerTeam, 1.0 AS weight");
        }
        statement.push_sql(" FROM ");
        statement.push_identifier(COST_TABLE);
        statement.push_sql(" WHERE TRUE");
        statement.append(&self.scoped_where(start, last_day));
        statement.push_sql(" AND ((");
        statement.append(&window_filter(start, last_day));
        statement.push_sql(")");
        if let Some(partition) = partition {
            statement.push_sql(" AND (").append(partition).push_sql(")");
        }
        statement.push_sql(")");
        statement
    }

    async fn rows(
        &self,
        client: &ClickHouseClient,
        statement: &Statement,
    ) -> Result<Vec<Value>, CostReadError> {
        let settings = QuerySettings {
            max_threads: Some(4),
            ..QuerySettings::background()
            caller: None,
        };
        client
            .query_statement_json_values(statement, &settings)
            .await
            .map_err(|err| {
                CostReadError(format!(
                    "The budget's costs could not be read from ClickHouse: {err}"
                ))
            })
    }

    /// `directAmounts`: what the scope cost each day, or each month.
    async fn amounts(
        &self,
        client: &ClickHouseClient,
        start: NaiveDate,
        last_day: NaiveDate,
        by_month: bool,
    ) -> Result<BTreeMap<String, f64>, CostReadError> {
        let bucket = if by_month {
            "toString(toStartOfMonth(toDate(day, 'UTC')))"
        } else {
            "toString(toDate(day, 'UTC'))"
        };
        let group_number = self.group_number();
        let mut amounts = BTreeMap::new();
        for part in self.parts() {
            let mut statement = Statement::new();
            statement
                .push_sql("SELECT groupNumber, bucket, sum(spend * weight) AS amount FROM (SELECT ")
                .append(&self.group_number_expression(&part.facts))
                .push_sql(&format!(
                    " AS groupNumber, {bucket} AS bucket, spend, weight FROM ("
                ))
                .append(&self.source_statement(
                    &part.facts,
                    start,
                    last_day,
                    part.partition.as_ref(),
                ))
                .push_sql(")) GROUP BY groupNumber, bucket ORDER BY groupNumber, bucket");
            for row in self.rows(client, &statement).await? {
                let row_group = row.get("groupNumber").map_or(0.0, js::to_number);
                if group_number != 0 && row_group != f64::from(group_number) {
                    continue;
                }
                let bucket = row
                    .get("bucket")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let key = if by_month {
                    bucket.get(..7).unwrap_or(bucket).to_string()
                } else {
                    bucket.to_string()
                };
                *amounts.entry(key).or_insert(0.0) += amount_of(&row);
            }
        }
        Ok(amounts)
    }

    /// `platformRows` (`platformResourcesStatement`): the App Platforms services' billed
    /// resources in the read's costs from `start` to `last_day`, by account, Region, service
    /// and resource - what an app's resources are found in.
    pub async fn read_platform_rows(
        &self,
        client: &ClickHouseClient,
        start: NaiveDate,
        last_day: NaiveDate,
    ) -> Result<Vec<PlatformResourceRow>, CostReadError> {
        let services: Vec<String> = CLOUD_PLATFORM_ALL_BILLED_SERVICES
            .iter()
            .map(|service| service.to_lowercase())
            .collect();
        let mut statement = Statement::new();
        statement.push_sql("SELECT accountId, region, service, resourceId FROM ");
        statement.push_identifier(COST_TABLE);
        statement.push_sql(" WHERE TRUE");
        statement.append(&self.scoped_where(start, last_day));
        statement.push_sql(" AND resourceId != '' AND has(");
        statement.push_text_array_param(&services, ParamOptions::hex());
        statement.push_sql(
            ", lowerUTF8(service)) GROUP BY accountId, region, service, resourceId LIMIT ",
        );
        statement.push_param(ChParamType::Int64, PLATFORM_ROWS_PER_READ.to_string());
        let text = |row: &Value, column: &str| {
            row.get(column)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        Ok(self
            .rows(client, &statement)
            .await?
            .iter()
            .map(|row| PlatformResourceRow {
                account_id: text(row, "accountId"),
                region: text(row, "region"),
                service: text(row, "service"),
                resource_id: text(row, "resourceId"),
            })
            .collect())
    }

    /// `readDays`: what the scope cost each day from `start` to `last_day`.
    pub async fn read_days(
        &self,
        client: &ClickHouseClient,
        start: NaiveDate,
        last_day: NaiveDate,
    ) -> Result<DailyTotals, CostReadError> {
        if (last_day - start).num_days() + 1 > MAX_DAYS_BY_DAY {
            return Err(CostReadError(format!(
                "A budget reads at most {MAX_DAYS_BY_DAY} days by the day."
            )));
        }
        self.amounts(client, start, last_day, false).await
    }

    /// `readMonths`: what the scope cost each month from `start` to `last_day`.
    pub async fn read_months(
        &self,
        client: &ClickHouseClient,
        start: NaiveDate,
        last_day: NaiveDate,
    ) -> Result<BTreeMap<String, f64>, CostReadError> {
        self.amounts(client, start, last_day, true).await
    }

    /// `readDaysByService`: what each service of the scope cost each day.
    pub async fn read_days_by_service(
        &self,
        client: &ClickHouseClient,
        start: NaiveDate,
        last_day: NaiveDate,
    ) -> Result<DailyServiceTotals, CostReadError> {
        let mut totals = DailyServiceTotals::new();
        for part in self.parts() {
            let mut statement = Statement::new();
            statement
                .push_sql("SELECT bucket, key, sum(spend * weight) AS amount FROM (SELECT ")
                .append(&self.group_number_expression(&part.facts))
                .push_sql(" AS groupNumber, toString(toDate(day, 'UTC')) AS bucket, service AS key, spend, weight FROM (")
                .append(&self.source_statement(&part.facts, start, last_day, part.partition.as_ref()))
                .push_sql(")) WHERE groupNumber = ")
                .push_param(ChParamType::Int64, self.group_number().to_string())
                .push_sql(" GROUP BY bucket, key ORDER BY bucket, key");
            for row in self.rows(client, &statement).await? {
                let day = row
                    .get("bucket")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let service = row
                    .get("key")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                *totals.entry(day).or_default().entry(service).or_insert(0.0) += amount_of(&row);
            }
        }
        Ok(totals)
    }

    /// `readTopServices`: the services that cost the most from `start` to `last_day`, most
    /// first, to the cent.
    pub async fn read_top_services(
        &self,
        client: &ClickHouseClient,
        start: NaiveDate,
        last_day: NaiveDate,
        limit: usize,
    ) -> Result<Vec<(String, f64)>, CostReadError> {
        let parts = self.parts();
        let per_part = if parts.len() > 1 { limit * 5 } else { limit };
        let mut totals: BTreeMap<String, f64> = BTreeMap::new();
        for part in &parts {
            let mut statement = Statement::new();
            statement
                .push_sql("SELECT key, sum(spend * weight) AS amount FROM (SELECT ")
                .append(&self.group_number_expression(&part.facts))
                .push_sql(" AS groupNumber, service AS key, spend, weight FROM (")
                .append(&self.source_statement(
                    &part.facts,
                    start,
                    last_day,
                    part.partition.as_ref(),
                ))
                .push_sql(")) WHERE groupNumber = ")
                .push_param(ChParamType::Int64, self.group_number().to_string())
                .push_sql(" GROUP BY key ORDER BY amount DESC, key ASC LIMIT ")
                .push_param(ChParamType::Int64, per_part.to_string());
            for row in self.rows(client, &statement).await? {
                let key = row
                    .get("key")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                *totals.entry(key).or_insert(0.0) += amount_of(&row);
            }
        }
        let mut top: Vec<(String, f64)> = totals
            .into_iter()
            .map(|(service, amount)| (service, round_cents(amount)))
            .filter(|(service, amount)| !service.is_empty() && *amount >= 0.01)
            .collect();
        top.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| locale_order(&a.0, &b.0)));
        top.truncate(limit);
        Ok(top)
    }
}

/// A row's amount: a finite number, or 0.
fn amount_of(row: &Value) -> f64 {
    let amount = row.get("amount").map_or(0.0, js::to_number);
    if amount.is_finite() {
        amount
    } else {
        0.0
    }
}

/// The start of a day, as ClickHouse's `DateTime` reads it.
fn day_start(day: NaiveDate) -> String {
    format_clickhouse_datetime(Utc.from_utc_datetime(&day.and_time(NaiveTime::MIN)))
}

/// `windowFilter`: the costs of the days from `start` to `last_day`.
fn window_filter(start: NaiveDate, last_day: NaiveDate) -> Statement {
    let mut statement = Statement::new();
    statement.push_sql("day >= ");
    statement.push_param(ChParamType::DateTime, day_start(start));
    statement.push_sql(" AND day <= ");
    statement.push_param(ChParamType::DateTime, day_start(last_day));
    statement
}

/// `getHistoryWindow`: the full months of the costs ClickHouse still keeps, up to last month;
/// `None` when none is full.
pub fn history_window(today: NaiveDate, kept_days: i64) -> Option<(NaiveDate, NaiveDate)> {
    use super::costs::{add_days, add_months, start_of_month};
    let this_month = start_of_month(today);
    let oldest_kept = add_days(today, -(kept_days - 1));
    let mut start = start_of_month(oldest_kept);
    if start < oldest_kept {
        start = add_months(start, 1);
    }
    let last_day = add_days(this_month, -1);
    if last_day < start {
        return None;
    }
    Some((start, last_day))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud_budgets::words::from_day;

    #[test]
    fn the_history_read_is_of_whole_months_still_kept() -> Result<(), Box<dyn std::error::Error>> {
        let today = from_day("2026-11-20").ok_or("day")?;
        let (start, last_day) = history_window(today, 400).ok_or("window")?;
        assert_eq!(start.to_string(), "2025-11-01");
        assert_eq!(last_day.to_string(), "2026-10-31");
        Ok(())
    }

    #[test]
    fn a_large_filter_is_read_in_parts() {
        let mut facts = Facts::default();
        for index in 0..20_000u32 {
            facts
                .resource_hashes
                .push(format!("{:016X}", u64::from(index) * 0x0123_4567_89AB));
            facts.resource_classes.push(1);
        }
        let read = ScopeRead {
            project_id: Uuid::nil(),
            scope: BudgetScope::Filter,
            cloud_account_id: None,
            rules: Vec::new(),
            facts,
            currency: "USD".to_string(),
            basis: CostBasis::Billed,
            caller: None,
        };
        let parts = read.parts();
        assert_eq!(parts.len(), 4);
        let total: usize = parts.iter().map(|p| p.facts.resource_hashes.len()).sum();
        assert_eq!(total, 20_000);
    }
}
