//! A budget of every account, or of one, for a month and with no rule of its own of an
//! unusual day is checked from the accounts' own summaries (`CloudAccount.costSummary`), as
//! Node's `CloudBudgetEvaluator.checkFromSummaries` does: each account read this month, in
//! the budget's currency and basis, and each account's unusual days.

use super::costs::{
    group_by_day, is_usd, started_anomalies, CostAnomaly, CostBasis, CLOUD_COST_USD,
};
use super::decide::{oldest_anomaly_day, AnomalyDay, Spend, ALERT_SERVICES};
use super::words::{locale_order, round_cents};
use chrono::{DateTime, NaiveDate, Utc};
use ou_model_hooks::js;
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// A summary's state that says the account's costs were read (`CloudCostState.Reading`).
const READING: &str = "reading";

/// The states a summary may be in (`CloudCostState`).
const STATES: [&str; 5] = ["reading", "not-allowed", "not-set-up", "failed", "queued"];

/// One basis's figures of a summary (`CloudCostBasisFigures`), the part a budget reads.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SummaryFigures {
    /// This month so far.
    pub month_to_date: f64,
    /// This month on course.
    pub projected_month: f64,
    /// What cost the most this month.
    pub top_services: Vec<(String, f64)>,
    /// The newest day read.
    pub latest_day: Option<String>,
    /// The unusual days found.
    pub anomalies: Vec<CostAnomaly>,
}

/// An account's cost summary as a budget reads it (`CloudAccountCostSummary`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CostSummary {
    /// Whether the account's costs could be read.
    pub state: String,
    /// The currency its figures are in.
    pub currency: String,
    /// Its billed figures.
    pub figures: SummaryFigures,
    /// Its amortized and net figures.
    pub bases: BTreeMap<&'static str, SummaryFigures>,
    /// Its figures in US dollars, when they are in another currency.
    pub in_usd: Option<InUsd>,
    /// When it was read.
    pub read_at: String,
}

/// A summary's figures converted to US dollars (`CloudCostSummaryInUsd`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InUsd {
    /// Billed.
    pub figures: SummaryFigures,
    /// Amortized and net.
    pub bases: BTreeMap<&'static str, SummaryFigures>,
}

fn read_number(value: Option<&Value>) -> f64 {
    let number = value.map_or(f64::NAN, js::to_number);
    if number.is_finite() {
        number
    } else {
        0.0
    }
}

/// `readCloudCostBasisFigures`.
fn read_figures(record: &Map<String, Value>) -> SummaryFigures {
    let top_services = record
        .get("topServices")
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter_map(|entry| {
                    let item = entry.as_object()?;
                    let service = item.get("service")?.as_str()?;
                    Some((service.to_string(), read_number(item.get("amount"))))
                })
                .collect()
        })
        .unwrap_or_default();
    SummaryFigures {
        month_to_date: read_number(record.get("monthToDate")),
        projected_month: read_number(record.get("projectedMonth")),
        top_services,
        latest_day: record
            .get("latestDay")
            .and_then(Value::as_str)
            .filter(|d| !d.is_empty())
            .map(str::to_string),
        anomalies: record
            .get("anomalies")
            .and_then(Value::as_array)
            .map(|entries| entries.iter().filter_map(CostAnomaly::read).collect())
            .unwrap_or_default(),
    }
}

/// `readCloudCostSummaryBases`: the amortized and net figures kept.
fn read_bases(value: Option<&Value>) -> BTreeMap<&'static str, SummaryFigures> {
    let mut bases = BTreeMap::new();
    if let Some(record) = value.and_then(Value::as_object) {
        for (key, entry) in record {
            let basis = match key.as_str() {
                "amortized" => "amortized",
                "net" => "net",
                _ => continue,
            };
            if let Some(entry) = entry.as_object() {
                bases.insert(basis, read_figures(entry));
            }
        }
    }
    bases
}

impl CostSummary {
    /// `readCloudAccountCostSummary`: a stored summary, read back; `None` when there is none
    /// or it is malformed.
    pub fn read(value: Option<&Value>) -> Option<Self> {
        let record = value?.as_object()?;
        let state = record.get("state")?.as_str()?;
        if !STATES.contains(&state) {
            return None;
        }
        let in_usd = record
            .get("inUsd")
            .and_then(Value::as_object)
            .map(|usd| InUsd {
                figures: read_figures(usd),
                bases: read_bases(usd.get("bases")),
            });
        Some(Self {
            state: state.to_string(),
            currency: record
                .get("currency")
                .and_then(Value::as_str)
                .filter(|c| !c.is_empty())
                .unwrap_or(CLOUD_COST_USD)
                .to_string(),
            figures: read_figures(record),
            bases: read_bases(record.get("bases")),
            in_usd,
            read_at: record
                .get("readAt")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        })
    }

    /// `getCloudAccountCostSummaryInBasis`: the summary's figures on `basis`, when it keeps them.
    pub fn in_basis(&self, basis: CostBasis) -> Self {
        if basis == CostBasis::Billed {
            return self.clone();
        }
        let Some(figures) = self.bases.get(basis.as_str()) else {
            return self.clone();
        };
        let in_usd = self.in_usd.as_ref().and_then(|usd| {
            usd.bases.get(basis.as_str()).map(|usd_figures| InUsd {
                figures: usd_figures.clone(),
                bases: usd.bases.clone(),
            })
        });
        let mut converted = self.clone();
        converted.figures = SummaryFigures {
            latest_day: figures
                .latest_day
                .clone()
                .or_else(|| self.figures.latest_day.clone()),
            ..figures.clone()
        };
        converted.in_usd = in_usd;
        converted
    }

    /// `getCloudAccountCostSummaryInCurrency`: the summary in `currency` - its own, or US
    /// dollars where it keeps them; `None` otherwise.
    pub fn in_currency(&self, currency: &str) -> Option<Self> {
        let wanted = currency.trim().to_uppercase();
        if self.currency.trim().to_uppercase() == wanted {
            return Some(self.clone());
        }
        if !is_usd(&wanted) {
            return None;
        }
        let usd = self.in_usd.as_ref()?;
        Some(Self {
            state: self.state.clone(),
            currency: CLOUD_COST_USD.to_string(),
            figures: SummaryFigures {
                latest_day: usd
                    .figures
                    .latest_day
                    .clone()
                    .or_else(|| self.figures.latest_day.clone()),
                ..usd.figures.clone()
            },
            bases: usd.bases.clone(),
            in_usd: None,
            read_at: self.read_at.clone(),
        })
    }

    /// Whether the summary was read this month, with the account's costs read.
    fn is_read_in(&self, month: &str) -> bool {
        self.state == READING
            && !self.read_at.is_empty()
            && read_month(&self.read_at).is_some_and(|read| read == month)
    }
}

/// `toCloudBudgetMonth(new Date(readAt))`: the month a summary was read in.
fn read_month(read_at: &str) -> Option<String> {
    let parsed = DateTime::parse_from_rfc3339(read_at)
        .map(|at| at.with_timezone(&Utc))
        .ok()?;
    Some(parsed.format("%Y-%m").to_string())
}

/// `CloudBudgetEvaluator.computeSpend`: the accounts read this month, added up in `currency`,
/// with what cost the most across them.
pub fn compute_spend(currency: &str, summaries: &[Option<CostSummary>], today: NaiveDate) -> Spend {
    let month = today.format("%Y-%m").to_string();
    let mut spend = Spend::default();
    let mut services: BTreeMap<String, f64> = BTreeMap::new();
    for own in summaries.iter().flatten() {
        if !own.is_read_in(&month) {
            continue;
        }
        let Some(summary) = own.in_currency(currency) else {
            spend.accounts_in_other_currencies += 1;
            continue;
        };
        spend.accounts_counted += 1;
        spend.spent += summary.figures.month_to_date;
        spend.projected += summary.figures.projected_month;
        for (service, amount) in &summary.figures.top_services {
            *services.entry(service.clone()).or_insert(0.0) += amount;
        }
    }
    spend.spent = round_cents(spend.spent);
    spend.projected = round_cents(spend.projected);
    let mut top: Vec<(String, f64)> = services
        .into_iter()
        .map(|(service, amount)| (service, round_cents(amount)))
        .filter(|(service, amount)| !service.is_empty() && *amount >= 0.01)
        .collect();
    top.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| locale_order(&a.0, &b.0)));
    top.truncate(ALERT_SERVICES);
    spend.top_services = top;
    spend
}

/// One account, as [`anomaly_days`] reads it.
#[derive(Debug, Clone)]
pub struct AccountSummary {
    /// The account's row id.
    pub id: String,
    /// Where it is: "the web account (AWS 123456789012)".
    pub scope: String,
    /// Its summary on the budget's basis.
    pub summary: Option<CostSummary>,
}

/// `CloudBudgetEvaluator.getAnomalyDays`: each account's unusual days of the last week that
/// started then, from its summary read this month.
pub fn anomaly_days(
    currency: &str,
    accounts: &[AccountSummary],
    today: NaiveDate,
) -> Vec<AnomalyDay> {
    let month = today.format("%Y-%m").to_string();
    let oldest = oldest_anomaly_day(today);
    let mut days = Vec::new();
    for account in accounts {
        let Some(summary) = account
            .summary
            .as_ref()
            .filter(|own| own.is_read_in(&month))
            .and_then(|own| own.in_currency(currency))
        else {
            continue;
        };
        for group in started_anomalies(&group_by_day(&summary.figures.anomalies)) {
            if group.day.as_str() >= oldest.as_str() {
                days.push(AnomalyDay {
                    account_row_id: account.id.clone(),
                    account_scope: account.scope.clone(),
                    day: group.day,
                    anomalies: group.anomalies,
                });
            }
        }
    }
    days
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud_budgets::words::from_day;
    use serde_json::json;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn today() -> Result<NaiveDate, Box<dyn std::error::Error>> {
        from_day("2026-11-20").ok_or_else(|| "day".into())
    }

    #[test]
    fn accounts_read_this_month_are_added_up_in_the_budgets_currency() -> TestResult {
        let usd = CostSummary::read(Some(&json!({
            "state": "reading", "currency": "USD", "readAt": "2026-11-20T08:00:00.000Z",
            "monthToDate": 400, "projectedMonth": 700,
            "topServices": [{"service": "Amazon EC2", "amount": 300}, {"service": "Amazon S3", "amount": 100}],
        })));
        let eur = CostSummary::read(Some(&json!({
            "state": "reading", "currency": "EUR", "readAt": "2026-11-19T08:00:00.000Z",
            "monthToDate": 90, "projectedMonth": 150,
            "inUsd": {"monthToDate": 100, "projectedMonth": 160, "topServices": [{"service": "Amazon EC2", "amount": 100}]},
        })));
        let stale = CostSummary::read(Some(&json!({
            "state": "reading", "currency": "USD", "readAt": "2026-10-31T08:00:00.000Z",
            "monthToDate": 999, "projectedMonth": 999,
        })));
        let gbp = CostSummary::read(Some(&json!({
            "state": "reading", "currency": "GBP", "readAt": "2026-11-19T08:00:00.000Z",
            "monthToDate": 10, "projectedMonth": 10,
        })));
        let spend = compute_spend("USD", &[usd, eur, stale, gbp, None], today()?);
        assert_eq!(spend.accounts_counted, 2);
        assert_eq!(spend.accounts_in_other_currencies, 1);
        assert!((spend.spent - 500.0).abs() < 1e-9);
        assert!((spend.projected - 860.0).abs() < 1e-9);
        assert_eq!(
            spend.top_services,
            vec![
                ("Amazon EC2".to_string(), 400.0),
                ("Amazon S3".to_string(), 100.0)
            ]
        );
        Ok(())
    }

    #[test]
    fn a_summary_reads_on_the_budgets_basis() {
        let summary = CostSummary::read(Some(&json!({
            "state": "reading", "currency": "USD", "readAt": "2026-11-20T08:00:00.000Z",
            "monthToDate": 400, "projectedMonth": 700,
            "bases": {"amortized": {"monthToDate": 380, "projectedMonth": 650}, "billed": {"monthToDate": 1}},
        })));
        let amortized = summary.as_ref().map(|s| s.in_basis(CostBasis::Amortized));
        assert_eq!(
            amortized.as_ref().map(|s| s.figures.month_to_date),
            Some(380.0)
        );
        let net = summary.as_ref().map(|s| s.in_basis(CostBasis::Net));
        assert_eq!(net.as_ref().map(|s| s.figures.month_to_date), Some(400.0));
        assert_eq!(CostSummary::read(Some(&json!({"state": "bogus"}))), None);
    }

    #[test]
    fn an_accounts_unusual_days_are_its_started_ones_of_the_last_week() -> TestResult {
        let summary = CostSummary::read(Some(&json!({
            "state": "reading", "currency": "USD", "readAt": "2026-11-20T08:00:00.000Z",
            "anomalies": [
                {"day": "2026-11-19", "service": "S3", "amount": 50, "usual": 5},
                {"day": "2026-11-18", "service": "S3", "amount": 50, "usual": 5},
                {"day": "2026-11-01", "service": "EC2", "amount": 50, "usual": 5},
            ],
        })));
        let days = anomaly_days(
            "USD",
            &[AccountSummary {
                id: "acc".to_string(),
                scope: "the web account (AWS 1)".to_string(),
                summary,
            }],
            today()?,
        );
        assert_eq!(days.len(), 1);
        assert_eq!(days.first().map(|d| d.day.as_str()), Some("2026-11-18"));
        Ok(())
    }
}
