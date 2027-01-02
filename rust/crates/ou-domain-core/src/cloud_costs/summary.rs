//! An account's costs at a glance (`CloudAccount.costSummary`), written after every read of
//! its costs from what is stored (Node's `CloudCostWriter.summarizePoints` and
//! `summarizeCloudAccountCosts`): the month so far and on course, last month, the last 30 days,
//! what cost the most, its unusual days and the tags its costs carry - on the billed basis, the
//! amortized and net ones beside it, and in US dollars for an account billed in another
//! currency whose cloud said what its costs came to in them.

use super::records::Window;
use super::writer::{
    amounts_of, has_points_in_usd, point_amount, read_stored, SeriesPoint, StoredSums,
};
use crate::cloud_budgets::costs::{
    add_days, add_months, days_in_month, find_anomalies, is_usd, project_month_cost,
    start_of_month, CostBasis, DailyServiceTotals, DailyTotals, CLOUD_COST_USD,
};
use crate::cloud_budgets::words::{from_day, locale_order, round_cost, to_day};
use chrono::{DateTime, Datelike, SecondsFormat, Utc};
use ou_db_ch::ClickHouseClient;
use ou_model_hooks::js::number_value;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use uuid::Uuid;

/// At most this many services are kept on an account's summary.
pub const CLOUD_COST_SUMMARY_TOP_SERVICES: usize = 5;
/// At most this many tags are kept on an account's summary.
pub const CLOUD_COST_SUMMARY_TAG_KEYS: usize = 25;

/// A cost as a summary writes it: to the hundredth of a cent, a whole number without a
/// fraction.
fn cost_value(amount: f64) -> Value {
    number_value(round_cost(amount))
}

/// `toISOString()`.
pub fn iso(now: DateTime<Utc>) -> String {
    now.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// `summarizeCloudAccountCosts`: an account's summary from its costs by day and this month's
/// by service.
pub fn summarize_account_costs(
    daily_totals: &DailyTotals,
    month_services: &BTreeMap<String, f64>,
    currency: &str,
    now: DateTime<Utc>,
) -> Map<String, Value> {
    let today = now.date_naive();
    let month_start = start_of_month(today);
    let last_month_start = add_months(month_start, -1);
    let last_month_start_day = to_day(last_month_start);
    let month_start_day = to_day(month_start);
    let thirty_days_back = to_day(add_days(today, -29));
    let today_day = to_day(today);
    let projection = project_month_cost(daily_totals, today);

    // The days the month is compared with last month by: its full days, and no more of them
    // than last month had.
    let latest = projection.latest_day.as_deref().and_then(from_day);
    let compared_days = latest
        .filter(|latest| *latest >= month_start)
        .map_or(0, |latest| latest.day() - 1)
        .min(days_in_month(last_month_start));

    let mut last_month = 0.0;
    let mut last_month_to_date = 0.0;
    let mut month_full_days = 0.0;
    let mut last_30_days = 0.0;
    for (day, amount) in daily_totals {
        let day_of_month = from_day(day).map_or(0, |d| d.day());
        let day = day.as_str();
        if day >= last_month_start_day.as_str() && day < month_start_day.as_str() {
            last_month += amount;
            if day_of_month <= compared_days {
                last_month_to_date += amount;
            }
        }
        if day >= month_start_day.as_str()
            && day <= today_day.as_str()
            && day_of_month <= compared_days
        {
            month_full_days += amount;
        }
        if day >= thirty_days_back.as_str() && day <= today_day.as_str() {
            last_30_days += amount;
        }
    }

    let mut top: Vec<(&String, f64)> = month_services
        .iter()
        .map(|(service, amount)| (service, *amount))
        .filter(|(_, amount)| *amount > 0.0)
        .collect();
    top.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| locale_order(a.0, b.0)));
    let top_services: Vec<Value> = top
        .into_iter()
        .take(CLOUD_COST_SUMMARY_TOP_SERVICES)
        .map(|(service, amount)| json!({"service": service, "amount": cost_value(amount)}))
        .collect();

    let mut summary = Map::new();
    summary.insert("state".to_string(), json!("reading"));
    summary.insert(
        "currency".to_string(),
        json!(if currency.is_empty() {
            CLOUD_COST_USD
        } else {
            currency
        }),
    );
    summary.insert(
        "monthToDate".to_string(),
        cost_value(projection.month_to_date),
    );
    summary.insert("lastMonth".to_string(), cost_value(last_month));
    summary.insert("monthFullDays".to_string(), cost_value(month_full_days));
    summary.insert(
        "lastMonthToDate".to_string(),
        cost_value(last_month_to_date),
    );
    summary.insert(
        "projectedMonth".to_string(),
        cost_value(projection.projected_month),
    );
    summary.insert("last30Days".to_string(), cost_value(last_30_days));
    summary.insert("topServices".to_string(), Value::Array(top_services));
    if let Some(latest_day) = projection.latest_day {
        summary.insert("latestDay".to_string(), json!(latest_day));
    }
    summary.insert("readAt".to_string(), json!(iso(now)));
    summary
}

/// `summarizeBasis`: an account's summary on one basis, from its points in its currency - its
/// days, this month's services and its unusual days, each on that basis.
pub fn summarize_basis(
    points: &[SeriesPoint],
    basis: CostBasis,
    currency: &str,
    now: DateTime<Utc>,
) -> Map<String, Value> {
    let month_start_day = to_day(start_of_month(now.date_naive()));
    let mut daily_totals = DailyTotals::new();
    let mut month_services: BTreeMap<String, f64> = BTreeMap::new();
    let mut daily_service_totals = DailyServiceTotals::new();
    for point in points {
        let amount = point_amount(point, basis);
        *daily_totals.entry(point.day.clone()).or_insert(0.0) += amount;
        *daily_service_totals
            .entry(point.day.clone())
            .or_default()
            .entry(point.service.clone())
            .or_insert(0.0) += amount;
        if point.day.as_str() >= month_start_day.as_str() {
            *month_services.entry(point.service.clone()).or_insert(0.0) += amount;
        }
    }
    let mut summary = summarize_account_costs(&daily_totals, &month_services, currency, now);
    let latest_day = summary
        .get("latestDay")
        .and_then(Value::as_str)
        .map(str::to_string);
    let anomalies = find_anomalies(&daily_service_totals, latest_day.as_deref());
    if !anomalies.is_empty() {
        summary.insert(
            "anomalies".to_string(),
            Value::Array(
                anomalies
                    .iter()
                    .map(|anomaly| {
                        json!({
                            "day": anomaly.day,
                            "service": anomaly.service,
                            "amount": number_value(anomaly.amount),
                            "usual": number_value(anomaly.usual),
                        })
                    })
                    .collect(),
            ),
        );
    }
    summary
}

/// `toCloudCostBasisFigures`: the figures a summary keeps for a basis.
pub fn to_basis_figures(summary: &Map<String, Value>) -> Map<String, Value> {
    let mut figures = Map::new();
    for key in [
        "monthToDate",
        "lastMonth",
        "monthFullDays",
        "lastMonthToDate",
        "projectedMonth",
        "last30Days",
        "topServices",
    ] {
        if let Some(value) = summary.get(key) {
            figures.insert(key.to_string(), value.clone());
        }
    }
    if let Some(day) = summary
        .get("latestDay")
        .and_then(Value::as_str)
        .filter(|day| !day.is_empty())
    {
        figures.insert("latestDay".to_string(), json!(day));
    }
    if let Some(anomalies) = summary
        .get("anomalies")
        .and_then(Value::as_array)
        .filter(|anomalies| !anomalies.is_empty())
    {
        figures.insert("anomalies".to_string(), Value::Array(anomalies.clone()));
    }
    figures
}

/// `summarizeCloudCostTagKeys`: the tags the costs carry, by what the costs that carry each
/// cost, the most first - the first `CLOUD_COST_SUMMARY_TAG_KEYS`.
pub fn summarize_tag_keys<'a>(points: impl IntoIterator<Item = &'a SeriesPoint>) -> Vec<Value> {
    let mut totals: BTreeMap<&str, f64> = BTreeMap::new();
    for point in points {
        for key in point.tags.keys() {
            *totals.entry(key.as_str()).or_insert(0.0) += point.amount;
        }
    }
    let mut keys: Vec<(&str, f64)> = totals
        .into_iter()
        .filter(|(_, amount)| *amount > 0.0)
        .collect();
    keys.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    keys.into_iter()
        .take(CLOUD_COST_SUMMARY_TAG_KEYS)
        .map(|(key, amount)| json!({"key": key, "amount": cost_value(amount)}))
        .collect()
}

/// The amortized and net figures of a summary, from the same points.
fn bases_of(points: &[SeriesPoint], currency: &str, now: DateTime<Utc>) -> Value {
    let mut bases = Map::new();
    for (key, basis) in [("amortized", CostBasis::Amortized), ("net", CostBasis::Net)] {
        bases.insert(
            key.to_string(),
            Value::Object(to_basis_figures(&summarize_basis(
                points, basis, currency, now,
            ))),
        );
    }
    Value::Object(bases)
}

/// `summarizeInUsd`: an account's figures in US dollars, from every one of its points at what
/// its cloud converted it to - on each basis, with the tags its last 30 days' costs carry.
pub fn summarize_in_usd(points: &[SeriesPoint], now: DateTime<Utc>) -> Map<String, Value> {
    let thirty_days_back = to_day(add_days(now.date_naive(), -29));
    let converted: Vec<SeriesPoint> = points
        .iter()
        .map(|point| {
            let amounts = amounts_of(point);
            SeriesPoint {
                currency: CLOUD_COST_USD.to_string(),
                amount: amounts.amount_in_usd,
                amortized_amount: Some(amounts.amortized_amount_in_usd),
                net_amount: Some(amounts.net_amount_in_usd),
                amount_in_usd: Some(amounts.amount_in_usd),
                amortized_amount_in_usd: Some(amounts.amortized_amount_in_usd),
                net_amount_in_usd: Some(amounts.net_amount_in_usd),
                ..point.clone()
            }
        })
        .collect();
    let mut figures = to_basis_figures(&summarize_basis(
        &converted,
        CostBasis::Billed,
        CLOUD_COST_USD,
        now,
    ));
    let tag_keys = summarize_tag_keys(
        converted
            .iter()
            .filter(|point| point.day.as_str() >= thirty_days_back.as_str()),
    );
    if !tag_keys.is_empty() {
        figures.insert("tagKeys".to_string(), Value::Array(tag_keys));
    }
    figures.insert(
        "bases".to_string(),
        bases_of(&converted, CLOUD_COST_USD, now),
    );
    figures
}

/// `summarizePoints`: each account's summary from its stored points - its figures on the
/// billed basis in the currency most of its cost is in, the amortized and net ones beside them,
/// the tags its last 30 days' costs carry, and its figures in US dollars when it is billed in
/// another currency its cloud converted every cost of.
pub fn summarize_points(
    points: &[SeriesPoint],
    cloud_account_ids: &[String],
    now: DateTime<Utc>,
) -> HashMap<String, Map<String, Value>> {
    let thirty_days_back = to_day(add_days(now.date_naive(), -29));
    let mut summaries = HashMap::new();
    for cloud_account_id in cloud_account_ids {
        let own: Vec<SeriesPoint> = points
            .iter()
            .filter(|point| &point.cloud_account_id == cloud_account_id)
            .cloned()
            .collect();
        let mut by_currency: BTreeMap<&str, f64> = BTreeMap::new();
        for point in &own {
            *by_currency.entry(point.currency.as_str()).or_insert(0.0) += point.amount.abs();
        }
        let mut currencies: Vec<(&str, f64)> = by_currency.into_iter().collect();
        currencies.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| locale_order(a.0, b.0)));
        let currency = currencies
            .first()
            .map_or(CLOUD_COST_USD.to_string(), |(currency, _)| {
                (*currency).to_string()
            });
        let in_currency: Vec<SeriesPoint> = own
            .iter()
            .filter(|point| point.currency == currency)
            .cloned()
            .collect();
        let mut summary = summarize_basis(&in_currency, CostBasis::Billed, &currency, now);
        let tag_keys = summarize_tag_keys(
            in_currency
                .iter()
                .filter(|point| point.day.as_str() >= thirty_days_back.as_str()),
        );
        if !tag_keys.is_empty() {
            summary.insert("tagKeys".to_string(), Value::Array(tag_keys));
        }
        summary.insert("bases".to_string(), bases_of(&in_currency, &currency, now));
        if !is_usd(&currency) && has_points_in_usd(&own) {
            summary.insert(
                "inUsd".to_string(),
                Value::Object(summarize_in_usd(&own, now)),
            );
        }
        summaries.insert(cloud_account_id.clone(), summary);
    }
    summaries
}

/// `getSummaryWindow`: the days an account's summary needs - from the start of last month (or
/// 30 days back, when that is earlier) through today.
pub fn summary_window(now: DateTime<Utc>) -> Window {
    let today = now.date_naive();
    let last_month_start = add_months(start_of_month(today), -1);
    let thirty_days_back = add_days(today, -29);
    Window {
        start: thirty_days_back.min(last_month_start),
        end: add_days(today, 1),
    }
}

/// `summarize`: each account's summary from what is stored.
pub async fn summarize(
    client: &ClickHouseClient,
    project_id: Uuid,
    cloud_account_ids: &[String],
    now: DateTime<Utc>,
) -> Result<HashMap<String, Map<String, Value>>, String> {
    if cloud_account_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let points = read_stored(
        client,
        project_id,
        cloud_account_ids,
        summary_window(now),
        StoredSums::OfServices,
    )
    .await?;
    Ok(summarize_points(&points, cloud_account_ids, now))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 16, 9, 30, 0)
            .single()
            .unwrap_or_default()
    }

    fn point(day: &str, service: &str, amount: f64) -> SeriesPoint {
        SeriesPoint {
            cloud_account_id: "row".to_string(),
            account_id: "123".to_string(),
            day: day.to_string(),
            service: service.to_string(),
            currency: "USD".to_string(),
            amount,
            ..SeriesPoint::default()
        }
    }

    #[test]
    fn a_summary_reads_the_month_last_month_and_the_last_30_days() {
        let mut points = Vec::new();
        for day in 1..=16 {
            points.push(point(&format!("2026-12-{day:02}"), "EC2", 10.0));
        }
        for day in 1..=30 {
            points.push(point(&format!("2026-11-{day:02}"), "S3", 2.0));
        }
        let mut tagged = point("2026-12-01", "Lambda", 5.0);
        tagged.tags.insert("team".to_string(), "web".to_string());
        points.push(tagged);
        let summaries = summarize_points(&points, &["row".to_string()], now());
        let summary = summaries.get("row").cloned().unwrap_or_default();
        assert_eq!(summary["state"], json!("reading"));
        assert_eq!(summary["currency"], json!("USD"));
        assert_eq!(summary["monthToDate"], json!(165));
        assert_eq!(summary["lastMonth"], json!(60));
        // The 15 full days of this month, and last month's first 15.
        assert_eq!(summary["monthFullDays"], json!(155));
        assert_eq!(summary["lastMonthToDate"], json!(30));
        assert_eq!(summary["latestDay"], json!("2026-12-16"));
        // The 15 days left at the last week's pace.
        assert_eq!(summary["projectedMonth"], json!(165 + 15 * 10));
        // Nov 17 - Dec 16.
        assert_eq!(summary["last30Days"], json!(14 * 2 + 165));
        assert_eq!(
            summary["topServices"][0],
            json!({"service": "EC2", "amount": 160})
        );
        assert_eq!(summary["tagKeys"], json!([{"key": "team", "amount": 5}]));
        assert_eq!(summary["bases"]["net"]["monthToDate"], json!(165));
        assert_eq!(summary["readAt"], json!("2026-12-16T09:30:00.000Z"));
        assert!(summary.get("inUsd").is_none());
    }

    #[test]
    fn an_account_billed_in_another_currency_has_its_dollars_too() {
        let mut eur = point("2026-12-15", "VM", 10.0);
        eur.currency = "EUR".to_string();
        eur.amount_in_usd = Some(12.0);
        let usd = point("2026-12-15", "Other", 1.0);
        let summaries = summarize_points(&[eur, usd], &["row".to_string()], now());
        let summary = summaries.get("row").cloned().unwrap_or_default();
        assert_eq!(summary["currency"], json!("EUR"));
        assert_eq!(summary["monthToDate"], json!(10));
        assert_eq!(summary["inUsd"]["monthToDate"], json!(13));
        assert_eq!(
            summary["inUsd"]["bases"]["amortized"]["monthToDate"],
            json!(13)
        );
    }

    #[test]
    fn a_summary_reads_from_last_month_or_30_days_back() {
        let window = summary_window(now());
        assert_eq!(super::to_day(window.start), "2026-11-01");
        assert_eq!(super::to_day(window.end), "2026-12-17");
        // On March 1st, 30 days back (January 31st) is earlier than last month's start.
        let early = Utc
            .with_ymd_and_hms(2026, 3, 1, 0, 0, 0)
            .single()
            .unwrap_or_default();
        assert_eq!(super::to_day(summary_window(early).start), "2026-01-31");
        // On March 2nd, both are February 1st.
        let later = Utc
            .with_ymd_and_hms(2026, 3, 2, 0, 0, 0)
            .single()
            .unwrap_or_default();
        assert_eq!(super::to_day(summary_window(later).start), "2026-02-01");
    }

    #[test]
    fn an_account_with_no_costs_reads_nothing() {
        let summaries = summarize_points(&[], &["row".to_string()], now());
        let summary = summaries.get("row").cloned().unwrap_or_default();
        assert_eq!(summary["monthToDate"], json!(0));
        assert!(summary.get("latestDay").is_none());
        assert_eq!(summary["topServices"], json!([]));
    }

    #[test]
    fn an_unusual_day_is_kept_on_its_basis() {
        let mut points = Vec::new();
        for day in 1..=15 {
            points.push(point(&format!("2026-12-{day:02}"), "EC2", 10.0));
        }
        points.push(point("2026-12-15", "EC2", 100.0));
        points.push(point("2026-12-16", "EC2", 1.0));
        let summary = summarize_basis(&points, CostBasis::Billed, "USD", now());
        let anomalies = summary["anomalies"].as_array().cloned().unwrap_or_default();
        assert!(!anomalies.is_empty(), "{summary:?}");
        assert_eq!(anomalies[0]["day"], json!("2026-12-15"));
        let figures = to_basis_figures(&summary);
        assert!(figures.contains_key("anomalies"));
        assert!(!figures.contains_key("state"));
    }
}
