//! What a budget's scope cost, read as Node's `CloudBudgetSpendReader` reads it: by day, by
//! month, by day and service, and the services that cost the most, in the budget's currency
//! and on its basis.
//!
//! - Every account, one account, or a filter: the costs of ClickHouse's `CloudCostV1`, a
//!   filter's rules compiled as a cost group's are, with the same statements.
//! - A cost group: what the group is charged, as its page says it - its rules' costs, its line
//!   items, its share of the shared groups - read through its view's allocation. Its unusual
//!   days are judged on its rules' own costs, before shared costs and line items, which are
//!   spread evenly and never spike on their own.
//!
//! A read that fails is an error, never zero: the budget it was for is not written.

use super::budget::BudgetScope;
use super::costs::{CostBasis, DailyServiceTotals, DailyTotals};
use super::rules::{Facts, Rule};
use super::words::{locale_order, round_cents};
use chrono::NaiveDate;
use ou_analytics_api::cloud_cost::allocation::query::{CostSql, CostSqlPart, TopDimension};
use ou_analytics_api::cloud_cost::allocation::read::{
    Allocation, AllocationReader, AllocationRequest, Extras, GroupAllocation,
};
use ou_analytics_api::cloud_cost::allocation::split::Interval;
use ou_analytics_api::cloud_cost::days::{day_start, CostWindow, CLOUD_COST_MAX_DAYS_BY_DAY};
use ou_analytics_api::cloud_cost::reader::{json_number, json_text};
use ou_analytics_api::AnalyticsApiError;
use std::collections::BTreeMap;
use uuid::Uuid;

/// What a budget whose cost group is gone is answered.
pub const BUDGET_GROUP_NOT_FOUND: &str = "This budget's cost group was not found. It may have been deleted: choose another group for the budget, or delete it.";

/// What a budget's reads count (`CloudBudgetScopeRead`), with the facts its filter reads.
/// Whose costs they are and who reads them is the [`AllocationReader`]'s they are read with.
#[derive(Debug, Clone, PartialEq)]
pub struct ScopeRead {
    /// What it counts.
    pub scope: BudgetScope,
    /// Its account, of an account budget.
    pub cloud_account_id: Option<Uuid>,
    /// Its cost group, of a cost group's budget.
    pub cloud_cost_group_id: Option<Uuid>,
    /// Its filter's rules, of a filter budget.
    pub rules: Vec<Rule>,
    /// What the rules read beyond a cost's own columns.
    pub facts: Facts,
    /// Its currency, upper case.
    pub currency: String,
    /// The basis its costs are on.
    pub basis: CostBasis,
    /// Today: a cost group's share of a shared group is weighed by the month so far.
    pub today: NaiveDate,
}

impl ScopeRead {
    /// The read with what its filter's rules read beyond the costs (`CloudCostAllocationFacts`).
    /// Node finds an app's billed resources in each read's own days; they are found here once,
    /// in every day `days` covers - a resource billed outside one read's days adds nothing to
    /// that read, so the sums are the same.
    pub async fn with_facts(
        mut self,
        reader: &AllocationReader<'_>,
        days: CostWindow,
    ) -> Result<Self, AnalyticsApiError> {
        if self.scope == BudgetScope::Filter && !self.rules.is_empty() {
            let from = reader
                .costs_from(days, &self.currency, &[], self.column())
                .await?;
            self.facts = reader.facts_of(&self.rules, &from).await?;
        }
        Ok(self)
    }

    fn column(&self) -> &'static str {
        self.basis.column(&self.currency)
    }

    fn group_id(&self) -> Result<String, AnalyticsApiError> {
        self.cloud_cost_group_id
            .map(|id| id.to_string())
            .ok_or_else(|| AnalyticsApiError::NotFound(BUDGET_GROUP_NOT_FOUND.to_string()))
    }

    /// The scope's costs over a window, in parts small enough to send each part's facts with
    /// it, and the group they are: a filter's 1, a cost group's place in its view - so a cost
    /// an earlier group takes is not this one's - and 0, every cost, otherwise.
    async fn parts(
        &self,
        reader: &AllocationReader<'_>,
        window: CostWindow,
    ) -> Result<(Vec<CostSqlPart>, usize), AnalyticsApiError> {
        let column = self.column();
        let accounts: Vec<String> = match (self.scope, self.cloud_account_id) {
            (BudgetScope::Account, Some(account)) => vec![account.to_string()],
            (BudgetScope::Account, None) => {
                return Err(AnalyticsApiError::NotFound(
                    "This budget's account was not found. It may have been deleted.".to_string(),
                ));
            }
            _ => Vec::new(),
        };
        let from = reader
            .costs_from(window, &self.currency, &accounts, column)
            .await?;
        let (groups, facts, group_number) = match self.scope {
            BudgetScope::Filter => (vec![self.rules.clone()], self.facts.clone(), 1),
            BudgetScope::CostGroup => {
                let group_id = self.group_id()?;
                let view_id = reader.view_of_group(&group_id).await?;
                let groups = reader.groups_of(&view_id).await?;
                let place = groups
                    .iter()
                    .position(|group| group.id == group_id)
                    .ok_or_else(|| {
                        AnalyticsApiError::NotFound(BUDGET_GROUP_NOT_FOUND.to_string())
                    })?;
                let rules: Vec<Rule> = groups
                    .iter()
                    .flat_map(|group| group.rules.iter().cloned())
                    .collect();
                let facts = reader.facts_of(&rules, &from).await?;
                let groups = groups.into_iter().map(|group| group.rules).collect();
                (groups, facts, place + 1)
            }
            BudgetScope::AllAccounts | BudgetScope::Account => (Vec::new(), Facts::default(), 0),
        };
        let sql = CostSql {
            from,
            groups,
            facts,
            column,
        };
        Ok((sql.parts(), group_number))
    }

    /// A cost group's read, through its view's allocation: what its page says.
    async fn read_group(
        &self,
        reader: &AllocationReader<'_>,
        window: CostWindow,
        interval: Interval,
        extras: Extras,
    ) -> Result<(Allocation, GroupAllocation), AnalyticsApiError> {
        let request = AllocationRequest {
            interval: Some(interval),
            currency: Some(self.currency.clone()),
            basis: Some(self.basis),
            compare_with_previous: false,
            extras,
            ..AllocationRequest::of(window, day_start(self.today))
        };
        reader.read_group(&self.group_id()?, &request).await
    }

    /// What the scope cost each bucket of a window, by the bucket's text; buckets with no cost
    /// are left out.
    async fn amounts(
        &self,
        reader: &AllocationReader<'_>,
        window: CostWindow,
        interval: Interval,
    ) -> Result<BTreeMap<String, f64>, AnalyticsApiError> {
        // "2026-11-02" by the day, "2026-11" by the month.
        let length = match interval {
            Interval::Day => 10,
            Interval::Month => 7,
        };
        let key = |bucket: &str| bucket.get(..length).unwrap_or(bucket).to_string();
        if self.scope == BudgetScope::CostGroup {
            let (allocation, group) = self
                .read_group(reader, window, interval, Extras::NONE)
                .await?;
            return Ok(allocation
                .buckets
                .iter()
                .zip(group.series)
                .filter(|(_, amount)| *amount != 0.0)
                .map(|(bucket, amount)| (key(bucket), amount))
                .collect());
        }
        let (parts, group_number) = self.parts(reader, window).await?;
        let mut amounts = BTreeMap::new();
        for part in &parts {
            for row in reader.cost_rows(&part.amounts(window, interval)).await? {
                // A read with no groups counts every cost; a filter, its own group.
                if group_number != 0 && json_number(row.get("groupNumber")) as usize != group_number
                {
                    continue;
                }
                *amounts
                    .entry(key(&json_text(row.get("bucket"))))
                    .or_insert(0.0) += json_number(row.get("amount"));
            }
        }
        Ok(amounts)
    }

    /// `readDays`: what the scope cost each day from `start` to `last_day`.
    pub async fn read_days(
        &self,
        reader: &AllocationReader<'_>,
        start: NaiveDate,
        last_day: NaiveDate,
    ) -> Result<DailyTotals, AnalyticsApiError> {
        let window = CostWindow { start, last_day };
        if window.days() > CLOUD_COST_MAX_DAYS_BY_DAY {
            return Err(AnalyticsApiError::Internal(format!(
                "A budget reads at most {CLOUD_COST_MAX_DAYS_BY_DAY} days by the day."
            )));
        }
        self.amounts(reader, window, Interval::Day).await
    }

    /// `readMonths`: what the scope cost each month from `start` to `last_day`.
    pub async fn read_months(
        &self,
        reader: &AllocationReader<'_>,
        start: NaiveDate,
        last_day: NaiveDate,
    ) -> Result<BTreeMap<String, f64>, AnalyticsApiError> {
        let window = CostWindow { start, last_day };
        self.amounts(reader, window, Interval::Month).await
    }

    /// `readDaysByService`: what each service of the scope cost each day - of a cost group, its
    /// rules' own costs.
    pub async fn read_days_by_service(
        &self,
        reader: &AllocationReader<'_>,
        start: NaiveDate,
        last_day: NaiveDate,
    ) -> Result<DailyServiceTotals, AnalyticsApiError> {
        let window = CostWindow { start, last_day };
        let (parts, group_number) = self.parts(reader, window).await?;
        let mut totals = DailyServiceTotals::new();
        for part in &parts {
            for row in reader
                .cost_rows(&part.days_by_service(window, group_number))
                .await?
            {
                *totals
                    .entry(json_text(row.get("bucket")))
                    .or_default()
                    .entry(json_text(row.get("key")))
                    .or_insert(0.0) += json_number(row.get("amount"));
            }
        }
        Ok(totals)
    }

    /// `readTopServices`: the services that cost the most from `start` to `last_day`, most
    /// first, to the cent.
    pub async fn read_top_services(
        &self,
        reader: &AllocationReader<'_>,
        start: NaiveDate,
        last_day: NaiveDate,
        limit: usize,
    ) -> Result<Vec<(String, f64)>, AnalyticsApiError> {
        let window = CostWindow { start, last_day };
        let mut totals: BTreeMap<String, f64> = BTreeMap::new();
        if self.scope == BudgetScope::CostGroup {
            let (_, group) = self
                .read_group(reader, window, Interval::Month, Extras::GROUP_SERVICES)
                .await?;
            for share in group.top_services.unwrap_or_default() {
                totals.insert(share.key, share.amount);
            }
        } else {
            let (parts, group_number) = self.parts(reader, window).await?;
            let per_part = if parts.len() > 1 { limit * 5 } else { limit };
            for part in &parts {
                let statement = part.top(window, group_number, TopDimension::Service, per_part);
                for row in reader.cost_rows(&statement).await? {
                    *totals.entry(json_text(row.get("key"))).or_insert(0.0) +=
                        json_number(row.get("amount"));
                }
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
        // Kept days < 1 full month returns None
        assert!(history_window(today, 5).is_none());
        Ok(())
    }

    #[tokio::test]
    async fn scope_read_validation_and_live_clickhouse_pg_paths_coverage_push(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let Some((_ch_guard, ch)) =
            ou_db_ch::testing::fresh_clickhouse_tables(&["CloudCostV1"]).await?
        else {
            return Ok(());
        };
        let pid = Uuid::new_v4();
        let props = ou_db_pg::InteractionProps::root();
        let reader = AllocationReader::new(&ch, &pool, &props, pid);
        let today = from_day("2026-11-20").ok_or("day")?;
        let start = from_day("2026-11-01").ok_or("start")?;

        // 1. Over-limit day window returns Internal error
        let all_scope = ScopeRead {
            scope: BudgetScope::AllAccounts,
            cloud_account_id: None,
            cloud_cost_group_id: None,
            rules: Vec::new(),
            facts: Facts::default(),
            currency: "USD".into(),
            basis: CostBasis::Amortized,
            today,
        };
        let too_wide_start = from_day("2024-01-01").ok_or("wide")?;
        assert!(all_scope
            .read_days(&reader, too_wide_start, today)
            .await
            .is_err());

        // 2. Account scope without account ID -> NotFound
        let missing_acct = ScopeRead {
            scope: BudgetScope::Account,
            ..all_scope.clone()
        };
        assert!(missing_acct.read_days(&reader, start, today).await.is_err());

        // 3. CostGroup scope without group ID -> NotFound; with unknown group ID -> NotFound
        let missing_grp = ScopeRead {
            scope: BudgetScope::CostGroup,
            ..all_scope.clone()
        };
        assert!(missing_grp.read_days(&reader, start, today).await.is_err());
        let unknown_grp = ScopeRead {
            scope: BudgetScope::CostGroup,
            cloud_cost_group_id: Some(Uuid::new_v4()),
            ..all_scope.clone()
        };
        assert!(unknown_grp
            .read_days_by_service(&reader, start, today)
            .await
            .is_err());
        assert!(unknown_grp
            .read_top_services(&reader, start, today, 5)
            .await
            .is_err());

        // 4. AllAccounts & Account & Filter scopes query ClickHouse cleanly (empty results for fresh pid)
        let days = all_scope.read_days(&reader, start, today).await?;
        assert!(days.is_empty());
        let months = all_scope.read_months(&reader, start, today).await?;
        assert!(months.is_empty());
        let by_svc = all_scope
            .read_days_by_service(&reader, start, today)
            .await?;
        assert!(by_svc.is_empty());
        let top = all_scope
            .read_top_services(&reader, start, today, 5)
            .await?;
        assert!(top.is_empty());

        let acct_scope = ScopeRead {
            scope: BudgetScope::Account,
            cloud_account_id: Some(Uuid::new_v4()),
            ..all_scope.clone()
        };
        assert!(acct_scope
            .read_months(&reader, start, today)
            .await?
            .is_empty());

        let filter_scope = ScopeRead {
            scope: BudgetScope::Filter,
            rules: Vec::new(),
            ..all_scope
        }
        .with_facts(
            &reader,
            CostWindow {
                start,
                last_day: today,
            },
        )
        .await?;
        assert!(filter_scope
            .read_days(&reader, start, today)
            .await?
            .is_empty());

        // 5. Exceeding CLOUD_COST_MAX_DAYS_BY_DAY returns Internal error cleanly
        let way_back = start - chrono::Duration::days(CLOUD_COST_MAX_DAYS_BY_DAY + 20);
        assert!(filter_scope
            .read_days(&reader, way_back, today)
            .await
            .is_err());

        // 6. Real CloudCostView + CloudCostGroup exercises BudgetScope::CostGroup in parts() & read_days_by_service!
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'SpendProj', $2, NOW(), NOW(), 1)"#,
        )
        .bind(pid)
        .bind(format!("sp-{}", pid.simple()))
        .execute(&pool)
        .await?;
        let view_id = Uuid::new_v4();
        let group_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "CloudCostView" ("_id", "projectId", "name", "grouping", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'SpendView', 'Manual', NOW(), NOW(), 1)"#,
        )
        .bind(view_id)
        .bind(pid)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "CloudCostGroup" (
                   "_id", "projectId", "cloudCostViewId", "name", "order",
                   "isShared", "sharedSplit", "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, $3, 'Platform', 1, FALSE, 'Proportional', NOW(), NOW(), 1)"#,
        )
        .bind(group_id)
        .bind(pid)
        .bind(view_id)
        .execute(&pool)
        .await?;
        let grp_scope = ScopeRead {
            scope: BudgetScope::CostGroup,
            cloud_cost_group_id: Some(group_id),
            ..filter_scope
        };
        let grp_days = grp_scope.read_days(&reader, start, today).await?;
        assert!(grp_days.is_empty());
        let grp_svc = grp_scope
            .read_days_by_service(&reader, start, today)
            .await?;
        assert!(grp_svc.is_empty());
        Ok(())
    }
}
