//! What a report adds to the costs, worked out as Node's
//! `Types/Cloud` works it out: the savings waiting in the accounts
//! (`CloudCost.readCloudAccountSavingsSummary`, `totalCloudSavings`), how
//! much of the spend commitments cover (`CloudCommitments`), and the
//! period's unusual days (`CloudCostAnomaly.findCloudCostDayAnomalies`).

use ou_analytics_api::cloud_cost::numbers::{locale_compare, round_cost};
use ou_analytics_api::cloud_cost::summary::CLOUD_COST_DEFAULT_CURRENCY;
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// `CloudCostState.Reading`: the state of a summary whose figures were read.
pub const READING: &str = "reading";
const SUMMARY_STATES: [&str; 5] = ["reading", "not-allowed", "not-set-up", "failed", "queued"];
const SAVING_KINDS: [&str; 5] = ["rightsize", "idle", "upgrade", "commitment", "other"];
const COMMITMENT_KINDS: [&str; 3] = ["savings-plans", "reservations", "committed-use-discounts"];

/// JavaScript's `Number(value)`, 0 for what is no finite number
/// (`readNumber`, `readAmount`).
fn read_number(value: Option<&Value>) -> f64 {
    let number = match value {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(0.0),
        Some(Value::String(text)) => {
            let text = text.trim();
            if text.is_empty() {
                0.0
            } else {
                text.parse::<f64>().unwrap_or(f64::NAN)
            }
        }
        Some(Value::Bool(true)) => 1.0,
        _ => 0.0,
    };
    if number.is_finite() {
        number
    } else {
        0.0
    }
}

/// `readOptionalAmount`: none for no value, else the number, none for no
/// finite number.
fn read_optional_amount(value: Option<&Value>) -> Option<f64> {
    match value {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) if text.is_empty() => None,
        Some(Value::String(text)) => text.trim().parse::<f64>().ok().filter(|n| n.is_finite()),
        Some(Value::Number(number)) => number.as_f64().filter(|n| n.is_finite()),
        Some(Value::Bool(flag)) => Some(if *flag { 1.0 } else { 0.0 }),
        Some(_) => None,
    }
}

fn text_of(record: &Map<String, Value>, key: &str) -> Option<String> {
    record
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

/// One account's ways to spend less at a glance (`CloudAccountSavingsSummary`),
/// as much of it as a report reads.
#[derive(Debug, Clone, PartialEq)]
pub struct SavingsSummary {
    /// Whether they were read.
    pub state: String,
    /// How many there are.
    pub count: u64,
    /// What they save a month together, in `currency`.
    pub monthly_savings: f64,
    /// The currency they are in.
    pub currency: String,
    /// How much of the spend its commitments cover.
    pub commitments: Option<CommitmentSummary>,
}

/// `readCloudAccountSavingsSummary`: none when there is none or it is
/// malformed.
pub fn read_savings_summary(value: Option<&Value>) -> Option<SavingsSummary> {
    let record = value?.as_object()?;
    let state = record.get("state")?.as_str()?;
    if !SUMMARY_STATES.contains(&state) {
        return None;
    }
    Some(SavingsSummary {
        state: state.to_string(),
        count: read_number(record.get("count")).round().max(0.0) as u64,
        monthly_savings: read_number(record.get("monthlySavings")).max(0.0),
        currency: text_of(record, "currency")
            .unwrap_or_else(|| CLOUD_COST_DEFAULT_CURRENCY.to_string()),
        commitments: read_commitment_summary(record.get("commitments"))
            .filter(|summary| SUMMARY_STATES.contains(&summary.state.as_str())),
    })
}

/// `getMostCommonCloudCurrency`: the currency counted the most, the
/// alphabetically first of two counted as often; US dollars with none.
fn most_common_currency(counts: &BTreeMap<String, u64>) -> String {
    let mut counted: Vec<(&String, &u64)> = counts.iter().collect();
    counted.sort_by(|a, b| b.1.cmp(a.1).then_with(|| locale_compare(a.0, b.0)));
    counted.first().map_or_else(
        || CLOUD_COST_DEFAULT_CURRENCY.to_string(),
        |(currency, _)| (*currency).clone(),
    )
}

/// Several accounts' savings as one (`totalCloudSavings`), as much as a
/// report reads: how many, and what they save a month.
#[derive(Debug, Clone, PartialEq)]
pub struct SavingsTotals {
    /// The currency they are totalled in.
    pub currency: String,
    /// How many ways to spend less there are.
    pub count: u64,
    /// What they save a month together.
    pub monthly_savings: f64,
}

/// `totalCloudSavings`: the accounts read (and those whose last read
/// failed but had some before), in `currency` when the costs are totalled
/// in one; an account in another currency is left out.
pub fn total_savings(
    summaries: &[Option<SavingsSummary>],
    currency: Option<&str>,
) -> SavingsTotals {
    let mut read: Vec<&SavingsSummary> = Vec::new();
    let mut by_currency: BTreeMap<String, u64> = BTreeMap::new();
    for summary in summaries.iter().flatten() {
        if summary.state == READING || summary.count > 0 {
            read.push(summary);
            if summary.count > 0 {
                *by_currency
                    .entry(summary.currency.to_uppercase())
                    .or_default() += 1;
            }
        }
    }
    let currency = currency
        .map_or_else(|| most_common_currency(&by_currency), str::to_string)
        .to_uppercase();
    let mut count = 0;
    let mut monthly_savings = 0.0;
    for summary in read {
        if summary.count > 0 && summary.currency.to_uppercase() != currency {
            continue;
        }
        count += summary.count;
        monthly_savings += summary.monthly_savings;
    }
    SavingsTotals {
        currency,
        count,
        monthly_savings: round_cost(monthly_savings),
    }
}

/// `CLOUD_SAVING_KIND_LABELS`: what a kind of saving is called.
fn saving_kind_label(kind: Option<&str>) -> &'static str {
    match kind {
        Some("rightsize") => "Rightsize",
        Some("idle") => "Stop or delete",
        Some("upgrade") => "Upgrade",
        Some("commitment") => "Commit to use",
        _ => "Other",
    }
}

/// `getCloudSavingActionText`, as the report builder calls it (in the
/// words it was stored in): the action, else what its kind is called.
pub fn saving_action_text(action: Option<&str>, kind: Option<&str>) -> String {
    let action = action.map(str::trim).unwrap_or_default();
    if action.is_empty() {
        let kind = kind.filter(|kind| SAVING_KINDS.contains(kind));
        return saving_kind_label(kind).to_string();
    }
    action.to_string()
}

/// One kind of commitment's figures (`CloudCommitmentKindFigures`).
#[derive(Debug, Clone, PartialEq)]
pub struct CommitmentFigures {
    /// What commitments paid for.
    pub covered_spend: f64,
    /// What ran on demand that one could have.
    pub on_demand_spend: f64,
    /// What the commitments cost, when the cloud says.
    pub commitment_spend: Option<f64>,
    /// What of them went unused, when the cloud says.
    pub unused_spend: Option<f64>,
}

/// An account's commitments (`CloudCommitmentSummary`), as much as a
/// report reads.
#[derive(Debug, Clone, PartialEq)]
pub struct CommitmentSummary {
    /// Whether they were read.
    pub state: String,
    /// The currency the figures are in.
    pub currency: String,
    /// Each kind's figures.
    pub kinds: Vec<CommitmentFigures>,
}

fn read_kind_figures(value: &Value) -> Option<CommitmentFigures> {
    let record = value.as_object()?;
    let kind = record.get("kind")?.as_str()?;
    if !COMMITMENT_KINDS.contains(&kind) {
        return None;
    }
    Some(CommitmentFigures {
        covered_spend: read_number(record.get("coveredSpend")).max(0.0),
        on_demand_spend: read_number(record.get("onDemandSpend")).max(0.0),
        commitment_spend: read_optional_amount(record.get("commitmentSpend")),
        unused_spend: read_optional_amount(record.get("unusedSpend")),
    })
}

/// `readCloudCommitmentSummary`.
pub fn read_commitment_summary(value: Option<&Value>) -> Option<CommitmentSummary> {
    let record = value?.as_object()?;
    let state = text_of(record, "state")?;
    let kinds = record
        .get("kinds")
        .and_then(Value::as_array)
        .map(|kinds| kinds.iter().filter_map(read_kind_figures).collect())
        .unwrap_or_default();
    Some(CommitmentSummary {
        state,
        currency: text_of(record, "currency")
            .map_or_else(|| "USD".to_string(), |c| c.to_uppercase()),
        kinds,
    })
}

/// Several accounts' commitments as one (`CloudCommitmentTotals`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CommitmentTotals {
    /// What commitments paid for.
    pub covered_spend: f64,
    /// What ran on demand that one could have.
    pub on_demand_spend: f64,
    /// What the commitments cost, where every cloud said.
    pub commitment_spend: Option<f64>,
    /// What of them went unused.
    pub unused_spend: Option<f64>,
    /// The accounts whose commitments were read, in the currency.
    pub accounts_read: u64,
    /// Those with a commitment.
    pub accounts_with_commitments: u64,
}

fn has_commitment(figures: &CommitmentFigures) -> bool {
    figures.covered_spend > 0.0 || figures.commitment_spend.unwrap_or(0.0) > 0.0
}

/// `totalCloudCommitments`: the summaries read in `currency`, added up.
pub fn total_commitments(
    summaries: &[Option<CommitmentSummary>],
    currency: &str,
) -> CommitmentTotals {
    let currency = currency.to_uppercase();
    let mut totals = CommitmentTotals::default();
    for summary in summaries.iter().flatten() {
        if summary.state != READING || summary.currency.to_uppercase() != currency {
            continue;
        }
        totals.accounts_read += 1;
        if summary.kinds.iter().any(has_commitment) {
            totals.accounts_with_commitments += 1;
        }
        for kind in &summary.kinds {
            totals.covered_spend += kind.covered_spend;
            totals.on_demand_spend += kind.on_demand_spend;
            if let (Some(commitment), Some(unused)) = (kind.commitment_spend, kind.unused_spend) {
                totals.commitment_spend = Some(totals.commitment_spend.unwrap_or(0.0) + commitment);
                totals.unused_spend = Some(totals.unused_spend.unwrap_or(0.0) + unused);
            }
        }
    }
    totals
}

/// A share as a percent, none with nothing to take it of (`percentOf`).
fn percent_of(part: f64, whole: f64) -> Option<f64> {
    if !part.is_finite() || !whole.is_finite() || whole <= 0.0 {
        return None;
    }
    Some(((part / whole) * 100.0).clamp(0.0, 100.0))
}

/// `getCloudCommitmentCoveragePercent`.
pub fn coverage_percent(totals: &CommitmentTotals) -> Option<f64> {
    let covered = totals.covered_spend.max(0.0);
    let on_demand = totals.on_demand_spend.max(0.0);
    percent_of(covered, covered + on_demand)
}

/// `getCloudCommitmentUtilizationPercent`.
pub fn utilization_percent(totals: &CommitmentTotals) -> Option<f64> {
    let (Some(commitment), Some(unused)) = (totals.commitment_spend, totals.unused_spend) else {
        return None;
    };
    let commitment = commitment.max(0.0);
    let unused = unused.max(0.0).min(commitment);
    percent_of(commitment - unused, commitment)
}

/// How many days before each day judged are its usual (`CLOUD_COST_ANOMALY_BASELINE_DAYS`).
pub const ANOMALY_BASELINE_DAYS: i64 = 14;
const ANOMALY_MIN_HISTORY_DAYS: usize = 7;
const ANOMALY_SERVICE_RATIO: f64 = 2.0;
const ANOMALY_ACCOUNT_RATIO: f64 = 1.5;
const ANOMALY_MIN_INCREASE: f64 = 10.0;
const ANOMALY_MIN_SHARE_PERCENT: f64 = 5.0;
const ANOMALIES_PER_DAY: usize = 5;

/// A day that cost more than usual (`CloudCostAnomaly`).
#[derive(Debug, Clone, PartialEq)]
pub struct Anomaly {
    /// The day, "2026-11-19".
    pub day: String,
    /// The service, "" for the account's whole spend.
    pub service: String,
    /// What it cost.
    pub amount: f64,
    /// What it usually costs.
    pub usual: f64,
}

/// `getCloudCostMedian`: 0 for none.
fn median(mut amounts: Vec<f64>) -> f64 {
    amounts.retain(|amount| amount.is_finite());
    amounts.sort_by(f64::total_cmp);
    let middle = amounts.len() / 2;
    match amounts.len() {
        0 => 0.0,
        n if n % 2 == 1 => amounts[middle],
        _ => (amounts[middle - 1] + amounts[middle]) / 2.0,
    }
}

/// Each day's cost by service, in one currency: day -> service -> amount,
/// in the order the days and services were first read.
pub type DailyServiceTotals = Vec<(String, Vec<(String, f64)>)>;

fn day_services<'a>(totals: &'a DailyServiceTotals, day: &str) -> Option<&'a Vec<(String, f64)>> {
    totals
        .iter()
        .find(|(known, _)| known == day)
        .map(|(_, services)| services)
}

fn day_total(totals: &DailyServiceTotals, day: &str) -> f64 {
    day_services(totals, day).map_or(0.0, |services| {
        services
            .iter()
            .fold(0.0, |total, (_, amount)| total + amount)
    })
}

/// `findCloudCostDayAnomalies`: one day's unusual spend against the 14 days
/// before it - the account's own first, then each service's by how far
/// above usual. Nothing for an account without 7 of them since its first
/// cost.
pub fn day_anomalies(totals: &DailyServiceTotals, day: chrono::NaiveDate) -> Vec<Anomaly> {
    let day_text = day.format("%Y-%m-%d").to_string();
    let first_cost_day = totals
        .iter()
        .filter(|(_, services)| {
            services
                .iter()
                .fold(0.0, |total, (_, amount)| total + amount)
                > 0.0
        })
        .map(|(day, _)| day.as_str())
        .min();
    let baseline_days: Vec<String> = (1..=ANOMALY_BASELINE_DAYS)
        .rev()
        .map(|back| {
            (day - chrono::Duration::days(back))
                .format("%Y-%m-%d")
                .to_string()
        })
        .filter(|baseline| first_cost_day.is_some_and(|first| baseline.as_str() >= first))
        .collect();
    if baseline_days.len() < ANOMALY_MIN_HISTORY_DAYS {
        return Vec::new();
    }
    let account_usual = median(
        baseline_days
            .iter()
            .map(|day| day_total(totals, day))
            .collect(),
    );
    let min_increase =
        ANOMALY_MIN_INCREASE.max((account_usual * ANOMALY_MIN_SHARE_PERCENT) / 100.0);
    let is_unusual = |amount: f64, usual: f64, ratio: f64| {
        amount >= usual * ratio && amount - usual >= min_increase
    };
    let mut anomalies = Vec::new();
    let account_amount = day_total(totals, &day_text);
    if is_unusual(account_amount, account_usual, ANOMALY_ACCOUNT_RATIO) {
        anomalies.push(Anomaly {
            day: day_text.clone(),
            service: String::new(),
            amount: round_cost(account_amount),
            usual: round_cost(account_usual),
        });
    }
    let mut services: Vec<Anomaly> = Vec::new();
    for (service, amount) in day_services(totals, &day_text).into_iter().flatten() {
        let usual = median(
            baseline_days
                .iter()
                .map(|baseline| {
                    day_services(totals, baseline)
                        .and_then(|services| services.iter().find(|(known, _)| known == service))
                        .map_or(0.0, |(_, amount)| *amount)
                })
                .collect(),
        );
        if is_unusual(*amount, usual, ANOMALY_SERVICE_RATIO) {
            services.push(Anomaly {
                day: day_text.clone(),
                service: service.clone(),
                amount: round_cost(*amount),
                usual: round_cost(usual),
            });
        }
    }
    services.sort_by(|a, b| {
        (b.amount - b.usual)
            .total_cmp(&(a.amount - a.usual))
            .then_with(|| locale_compare(&a.service, &b.service))
    });
    anomalies.extend(services);
    anomalies.truncate(ANOMALIES_PER_DAY);
    anomalies
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;
    use serde_json::json;

    #[test]
    fn savings_are_added_up_in_the_costs_currency() {
        let usd = read_savings_summary(Some(
            &json!({"state": "reading", "count": 3, "monthlySavings": 120.5, "currency": "usd"}),
        ));
        let eur = read_savings_summary(Some(
            &json!({"state": "reading", "count": 2, "monthlySavings": 40, "currency": "EUR"}),
        ));
        let failed = read_savings_summary(Some(
            &json!({"state": "failed", "count": 1, "monthlySavings": "9.5", "currency": "USD"}),
        ));
        let none = read_savings_summary(Some(&json!({"state": "nope"})));
        assert_eq!(none, None);
        let totals = total_savings(&[usd, eur, failed, None], Some("usd"));
        assert_eq!(
            (
                totals.count,
                totals.monthly_savings,
                totals.currency.as_str()
            ),
            (4, 130.0, "USD")
        );
        assert_eq!(
            saving_action_text(Some("  "), Some("idle")),
            "Stop or delete"
        );
        assert_eq!(saving_action_text(None, Some("made-up")), "Other");
        assert_eq!(saving_action_text(Some(" Stop "), None), "Stop");
    }

    #[test]
    fn commitments_cover_a_share_of_what_they_could() {
        let summary = read_commitment_summary(Some(&json!({
            "state": "reading", "currency": "usd",
            "kinds": [
                {"kind": "savings-plans", "coveredSpend": 75, "onDemandSpend": 25, "commitmentSpend": 80, "unusedSpend": 8},
                {"kind": "unknown", "coveredSpend": 1000},
                {"kind": "reservations", "coveredSpend": 0, "onDemandSpend": 100, "commitmentSpend": null}
            ]
        })));
        let other = read_commitment_summary(Some(
            &json!({"state": "reading", "currency": "EUR", "kinds": []}),
        ));
        let totals = total_commitments(&[summary, other, None], "USD");
        assert_eq!(totals.accounts_read, 1);
        assert_eq!(totals.accounts_with_commitments, 1);
        assert_eq!(coverage_percent(&totals), Some(37.5));
        assert_eq!(utilization_percent(&totals), Some(90.0));
        assert_eq!(utilization_percent(&CommitmentTotals::default()), None);
    }

    fn day(text: &str) -> NaiveDate {
        NaiveDate::parse_from_str(text, "%Y-%m-%d").unwrap_or_default()
    }

    #[test]
    fn a_day_far_above_the_fortnight_before_is_unusual() {
        let mut totals: DailyServiceTotals = (1..=14)
            .map(|n| {
                (
                    format!("2026-11-{n:02}"),
                    vec![("EC2".to_string(), 100.0), ("S3".to_string(), 20.0)],
                )
            })
            .collect();
        totals.push((
            "2026-11-15".to_string(),
            vec![
                ("EC2".to_string(), 300.0),
                ("S3".to_string(), 21.0),
                ("Lambda".to_string(), 50.0),
            ],
        ));
        let found = day_anomalies(&totals, day("2026-11-15"));
        let services: Vec<(&str, f64, f64)> = found
            .iter()
            .map(|a| (a.service.as_str(), a.amount, a.usual))
            .collect();
        assert_eq!(
            services,
            vec![
                ("", 371.0, 120.0),
                ("EC2", 300.0, 100.0),
                ("Lambda", 50.0, 0.0)
            ]
        );
        // Fewer than 7 days of history: nothing is judged.
        let short: DailyServiceTotals = totals.split_off(10);
        assert!(day_anomalies(&short, day("2026-11-15")).is_empty());

        // Cover read_optional_amount, read_savings_summary, total_savings (with tie-break & filtering), and saving_kind_label
        assert_eq!(read_optional_amount(None), None);
        assert_eq!(read_optional_amount(Some(&json!(null))), None);
        assert_eq!(read_optional_amount(Some(&json!(""))), None);
        assert_eq!(read_optional_amount(Some(&json!(" 42.5 "))), Some(42.5));
        assert_eq!(read_optional_amount(Some(&json!("nope"))), None);
        assert_eq!(read_optional_amount(Some(&json!(12.25))), Some(12.25));
        assert_eq!(read_optional_amount(Some(&json!(true))), Some(1.0));
        assert_eq!(read_optional_amount(Some(&json!(false))), Some(0.0));
        assert_eq!(read_optional_amount(Some(&json!([]))), None);

        assert!(read_savings_summary(None).is_none());
        assert!(read_savings_summary(Some(&json!({"state": "unknown"}))).is_none());
        let s_usd = read_savings_summary(Some(&json!({
            "state": "reading",
            "count": 3,
            "monthlySavings": 150.25,
            "currency": "USD"
        })));
        let s_eur = read_savings_summary(Some(&json!({
            "state": "failed",
            "count": 2,
            "monthlySavings": 80.0,
            "currency": "EUR"
        })));
        let s_eur2 = read_savings_summary(Some(&json!({
            "state": "reading",
            "count": 1,
            "monthlySavings": 20.0,
            "currency": "EUR"
        })));
        let tot_auto = total_savings(&[s_usd.clone(), s_eur.clone(), s_eur2], None);
        assert_eq!(tot_auto.currency, "EUR");
        assert_eq!(tot_auto.count, 3);
        assert_eq!(tot_auto.monthly_savings, 100.0);
        let tot_usd = total_savings(&[s_usd, s_eur], Some("usd"));
        assert_eq!(tot_usd.currency, "USD");
        assert_eq!(tot_usd.count, 3);
        assert_eq!(total_savings(&[], None).currency, "USD");

        for (kind, expected) in [
            (Some("rightsize"), "Rightsize"),
            (Some("idle"), "Stop or delete"),
            (Some("upgrade"), "Upgrade"),
            (Some("commitment"), "Commit to use"),
            (None, "Other"),
        ] {
            assert_eq!(saving_kind_label(kind), expected);
        }
    }
}
