//! The usage modules beside what Node's own code answered for the same inputs:
//! `tests/fixtures/node_usage.json.gz` was written by `Common/Types/OpenStack` of the Node server
//! (`9d77202ce4e`): `getOpenStackProjectHoldings`, `getOpenStackUsageInterval`,
//! `applyOpenStackUsageReading`, `sumOpenStackUsageQuantities`, `getOpenStackUsageTotals`,
//! `readOpenStackUsageQuantities`, `readOpenStackPriceList` and `getOpenStackUsageCost`, over
//! seeded random rows, readings and price lists. Quantities are JSON text, read in the order
//! Node iterated them.

use chrono::{DateTime, Utc};
use ou_openstack::price_list::{read_price_list_text, usage_cost, PriceList};
use ou_openstack::usage::{
    apply_usage_reading, has_usage, project_holdings, sum_usage_quantities, usage_interval,
    usage_totals, ProjectHolding, UsageByPeriod, UsageQuantities, UsageRows,
};
use serde_json::{json, Value};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const NODE: &[u8] = include_bytes!("../fixtures/node_usage.json.gz");

fn section(name: &str) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
    let node: Value = serde_json::from_reader(flate2::read::GzDecoder::new(NODE))?;
    let cases = node[name].as_array().cloned().unwrap_or_default();
    if cases.is_empty() {
        return Err(format!("the fixture has no {name}").into());
    }
    Ok(cases)
}

fn at(value: &Value) -> Result<Option<DateTime<Utc>>, chrono::ParseError> {
    value
        .as_str()
        .map(|text| DateTime::parse_from_rfc3339(text).map(|at| at.with_timezone(&Utc)))
        .transpose()
}

/// Whether two doubles are within `ulps` units in the last place of each other.
fn within_ulps(a: f64, b: f64, ulps: u64) -> bool {
    a == b
        || (a.is_sign_negative() == b.is_sign_negative()
            && a.to_bits().abs_diff(b.to_bits()) <= ulps)
}

/// Where `ours` and `node` differ: a whole number must be one exactly, and a fraction within two
/// units in the last place, since serde_json reads a fraction of 17 digits to within one of the
/// double Node wrote (its default, best-effort parsing).
fn differences(ours: &Value, node: &Value, path: &str, found: &mut Vec<String>) {
    match (ours, node) {
        (Value::Number(a), Value::Number(b)) => {
            let written_as_fraction = a.is_f64() && !b.is_f64();
            let fraction = a.is_f64() || b.is_f64();
            let same = !written_as_fraction
                && match (a.as_f64(), b.as_f64()) {
                    (Some(x), Some(y)) if fraction => within_ulps(x, y, 2),
                    _ => a == b,
                };
            if !same {
                found.push(format!("{path}: {a} where Node wrote {b}"));
            }
        }
        (Value::Array(a), Value::Array(b)) => {
            if a.len() != b.len() {
                found.push(format!(
                    "{path}: {} items where Node had {}",
                    a.len(),
                    b.len()
                ));
                return;
            }
            for (index, (x, y)) in a.iter().zip(b).enumerate() {
                differences(x, y, &format!("{path}[{index}]"), found);
            }
        }
        (Value::Object(a), Value::Object(b)) => {
            for key in a.keys().chain(b.keys().filter(|key| !a.contains_key(*key))) {
                match (a.get(key), b.get(key)) {
                    (Some(x), Some(y)) => differences(x, y, &format!("{path}.{key}"), found),
                    (x, y) => found.push(format!("{path}.{key}: {x:?} where Node had {y:?}")),
                }
            }
        }
        _ => {
            if ours != node {
                found.push(format!("{path}: {ours} where Node wrote {node}"));
            }
        }
    }
}

/// `ours` is `node`, as [`differences`] reads them.
fn assert_same(ours: &Value, node: &Value, what: &str) {
    let mut found = Vec::new();
    differences(ours, node, "", &mut found);
    assert!(found.is_empty(), "{what}: {}", found.join("\n"));
}

fn quantities(text: &Value) -> Result<UsageQuantities, serde_json::Error> {
    serde_json::from_str(text.as_str().unwrap_or("null"))
}

fn keys(quantities: &UsageQuantities) -> Value {
    json!(quantities
        .flavors
        .entries()
        .into_iter()
        .map(|(key, _)| key)
        .collect::<Vec<_>>())
}

/// Node's quantities, read back from its text, beside ours: the same values, the keys in the same
/// order.
fn assert_quantities(ours: &UsageQuantities, node: &[Value], what: &str) -> TestResult {
    let node_quantities: Value = serde_json::from_str(node[0].as_str().unwrap_or("null"))?;
    assert_same(
        &serde_json::to_value(ours)?,
        &node_quantities,
        &format!("{what}: quantities"),
    );
    assert_eq!(keys(ours), node[1], "{what}: flavor order");
    Ok(())
}

#[test]
fn what_each_project_holds_is_what_node_worked_out() -> TestResult {
    for (index, case) in section("holdingCases")?.iter().enumerate() {
        let rows: UsageRows = serde_json::from_value(case["rows"].clone())?;
        let ours = serde_json::to_value(project_holdings(&rows))?;
        assert_same(&ours, &case["output"], &format!("case {index}"));
    }
    Ok(())
}

#[test]
fn a_reading_s_interval_is_node_s() -> TestResult {
    for (index, case) in section("intervals")?.iter().enumerate() {
        let now = at(&case["now"])?.ok_or("now")?;
        let ours = serde_json::to_value(usage_interval(at(&case["lastReadAt"])?, now))?;
        assert_same(&ours, &case["output"], &format!("case {index}"));
    }
    Ok(())
}

fn by_period(value: &Value) -> Result<UsageByPeriod, serde_json::Error> {
    let mut periods = Vec::new();
    for period in value.as_array().into_iter().flatten() {
        let mut rows = Vec::new();
        for row in period[1].as_array().into_iter().flatten() {
            rows.push((
                row[0].as_str().unwrap_or("").to_string(),
                quantities(&row[1])?,
            ));
        }
        periods.push((period[0].as_str().unwrap_or("").to_string(), rows));
    }
    Ok(periods)
}

fn assert_periods(
    ours: &UsageByPeriod,
    node: &Value,
    price_list: Option<&PriceList>,
    what: &str,
) -> TestResult {
    let node = node.as_array().ok_or("periods")?;
    assert_eq!(ours.len(), node.len(), "{what}: periods");
    for ((period, rows), node_period) in ours.iter().zip(node) {
        assert_eq!(json!(period), node_period[0], "{what}");
        let node_rows = node_period[1].as_array().ok_or("rows")?;
        assert_eq!(rows.len(), node_rows.len(), "{what} {period}: projects");
        for ((id, quantities), node_row) in rows.iter().zip(node_rows) {
            let row = node_row.as_array().ok_or("row")?;
            let what = format!("{what} {period} {id}");
            assert_eq!(json!(id), row[0], "{what}");
            assert_quantities(quantities, &row[1..3], &what)?;
            assert_same(
                &serde_json::to_value(usage_totals(quantities))?,
                &row[3],
                &format!("{what}: totals"),
            );
            assert_same(
                &serde_json::to_value(usage_cost(quantities, price_list))?,
                &row[4],
                &format!("{what}: cost"),
            );
        }
    }
    Ok(())
}

#[test]
fn a_reading_adds_up_and_costs_what_node_s_did() -> TestResult {
    for (index, case) in section("applied")?.iter().enumerate() {
        let what = format!("case {index}");
        let now = at(&case["now"])?.ok_or("now")?;
        let interval = usage_interval(at(&case["lastReadAt"])?, now);
        let holdings: Vec<ProjectHolding> =
            serde_json::from_str(case["holdingsFrom"].as_str().unwrap_or("[]"))?;
        let months = by_period(&case["months"])?;
        let price_list = read_price_list_text(&case["priceList"].to_string());
        let applied = apply_usage_reading(&months, &holdings, &interval);
        let output = &case["output"];
        assert_periods(
            &applied.months,
            &output["months"],
            price_list.as_ref(),
            &what,
        )?;
        assert_periods(
            &applied.closed_days,
            &output["closedDays"],
            price_list.as_ref(),
            &what,
        )?;
        assert_same(
            &json!(applied
                .counted_hours_by_month
                .iter()
                .map(|(month, hours)| json!([month, ou_kubernetes::js::number_value(*hours)]))
                .collect::<Vec<_>>()),
            &output["countedHoursByMonth"],
            &format!("{what}: counted hours"),
        );
        let all: Vec<&UsageQuantities> = applied
            .months
            .iter()
            .flat_map(|(_, rows)| rows.iter().map(|(_, quantities)| quantities))
            .collect();
        let sum = sum_usage_quantities(all);
        let node_sum = output["sum"].as_array().ok_or("sum")?;
        assert_quantities(&sum, &node_sum[0..2], &format!("{what}: sum"))?;
        assert_same(
            &serde_json::to_value(usage_totals(&sum))?,
            &node_sum[2],
            &format!("{what}: sum totals"),
        );
        assert_eq!(json!(has_usage(&sum)), node_sum[3], "{what}: has usage");
    }
    Ok(())
}

#[test]
fn a_row_s_quantities_are_read_as_node_read_them() -> TestResult {
    for case in section("quantityCases")? {
        let text = case["text"].as_str().unwrap_or("null");
        let ours: UsageQuantities = serde_json::from_str(text)?;
        let node = case["output"].as_array().ok_or("output")?;
        assert_quantities(&ours, &node[0..2], text)?;
        let types: Vec<&str> = ours
            .volume_gb_hours_by_type
            .entries()
            .into_iter()
            .map(|(key, _)| key)
            .collect();
        assert_eq!(json!(types), node[2], "{text}: volume type order");
    }
    Ok(())
}

#[test]
fn a_price_list_is_read_as_node_read_it() -> TestResult {
    for case in section("priceLists")? {
        let ours = serde_json::to_value(read_price_list_text(&case["value"].to_string()))?;
        assert_same(&ours, &case["output"], &case["value"].to_string());
    }
    Ok(())
}
