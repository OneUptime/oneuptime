//! The spend module beside what Node's own code answered for the same inputs:
//! `tests/fixtures/node_spend.json.gz` was written by `OpenStackSpendSnapshot.ts` of the Node
//! server (`9d77202ce4e`): `readOpenStackRatedByPeriod`, `getOpenStackSpendProjectRead`,
//! `getOpenStackSpendSummary`, `getOpenStackSpendDay`, `addOpenStackSpendCoverage`,
//! `getOpenStackSameDayLastMonth` and `getOpenStackPriceListKey`, over seeded random inputs.

use chrono::{DateTime, Utc};
use ou_openstack::price_list::read_price_list;
use ou_openstack::spend::{
    add_spend_coverage, price_list_key, read_rated_by_period, same_day_last_month, spend_day,
    spend_project_read, spend_summary, ProjectNames, ProjectReadInputs, SpendCoverage,
};
use ou_openstack::usage::{ProjectHolding, UsageQuantities, UsageTotals};
use serde_json::{json, Value};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const NODE: &[u8] = include_bytes!("../fixtures/node_spend.json.gz");

fn section(name: &str) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
    let node: Value = serde_json::from_reader(flate2::read::GzDecoder::new(NODE))?;
    let cases = node[name].as_array().cloned().unwrap_or_default();
    if cases.is_empty() {
        return Err(format!("the fixture has no {name}").into());
    }
    Ok(cases)
}

fn at(value: &Value) -> Result<DateTime<Utc>, Box<dyn std::error::Error>> {
    Ok(DateTime::parse_from_rfc3339(value.as_str().ok_or("a date")?)?.with_timezone(&Utc))
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or("null")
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

#[test]
fn each_project_s_month_and_the_cloud_s_are_what_node_worked_out() -> TestResult {
    let reads = section("reads")?;
    let summaries = section("summaries")?;
    for (index, (case, summary)) in reads.iter().zip(&summaries).enumerate() {
        let now = at(&case["now"])?;
        let price_list = read_price_list(Some(&case["priceList"]));
        let is_last_month_read = case["isLastMonthRead"] == json!(true);
        let mut project_reads = Vec::new();
        let mut this_months: Vec<UsageQuantities> = Vec::new();
        let mut last_months: Vec<UsageQuantities> = Vec::new();
        for input in case["inputs"].as_array().into_iter().flatten() {
            let quantities: UsageQuantities = serde_json::from_str(text(&input["quantities"]))?;
            let last_month: UsageQuantities =
                serde_json::from_str(text(&input["lastMonthQuantities"]))?;
            let holding: Option<ProjectHolding> = match input["holding"].as_str() {
                Some(holding) => Some(serde_json::from_str(holding)?),
                None => None,
            };
            let rated_value: Value = serde_json::from_str(text(&input["rated"]))?;
            // Node's rated object, read back: each period's own reading, once.
            let rated = {
                let mut by_region = serde_json::Map::new();
                by_region.insert("rated:".to_string(), rated_value);
                read_rated_by_period(Some(&Value::Object(by_region)))
            };
            let names = ProjectNames {
                name: input["names"]["name"].as_str().map(str::to_string),
                domain_id: input["names"]["domainId"].as_str().map(str::to_string),
                domain_name: input["names"]["domainName"].as_str().map(str::to_string),
            };
            let read = spend_project_read(&ProjectReadInputs {
                open_stack_project_id: input["id"].as_str().unwrap_or(""),
                names,
                quantities: &quantities,
                last_month_quantities: &last_month,
                holding: holding.as_ref(),
                price_list: price_list.as_ref(),
                rated: &rated,
                this_month: case["thisMonth"].as_str().unwrap_or(""),
                last_month: case["lastMonth"].as_str().unwrap_or(""),
                is_last_month_read,
                now,
            });
            assert_same(
                &serde_json::to_value(&read)?,
                &input["output"],
                &format!("case {index} {}", input["id"]),
            );
            project_reads.push(read);
            this_months.push(quantities);
            last_months.push(last_month);
        }
        let ours = spend_summary(
            &project_reads,
            &this_months,
            &last_months,
            price_list.as_ref(),
            is_last_month_read,
        );
        assert_same(
            &serde_json::to_value(&ours)?,
            &summary["output"],
            &format!("case {index}: summary"),
        );
    }
    Ok(())
}

#[test]
fn ratings_are_added_up_by_period_as_node_added_them() -> TestResult {
    for (value, expected) in [
        (json!(null), json!({})),
        (
            json!({ "rated:A": { "2026-12": { "total": 2, "readAt": "2026-12-02T00:00:00.000Z" } },
                    "rated:B": { "2026-12": { "total": "1.5", "readAt": "2026-12-01T00:00:00.000Z" }, "2026-11": { "total": 0 } } }),
            json!({ "2026-12": { "total": 3.5, "readAt": "2026-12-01T00:00:00.000Z" } }),
        ),
        (
            json!({ "rated:A": { "2026-12": { "total": 2, "readAt": "" } }, "rated:B": { "2026-12": { "total": 1, "readAt": "x" } } }),
            json!({ "2026-12": { "total": 3, "readAt": "x" } }),
        ),
    ] {
        assert_eq!(
            serde_json::to_value(read_rated_by_period(Some(&value)))?,
            expected,
            "{value}"
        );
    }
    Ok(())
}

#[test]
fn days_coverage_and_the_same_day_last_month_are_node_s() -> TestResult {
    for case in section("days")? {
        let at_midnight: UsageTotals = serde_json::from_value(case["monthAtMidnight"].clone())?;
        let before: Option<UsageTotals> =
            serde_json::from_value(case["monthAtLastMidnight"].clone())?;
        let ours = spend_day(text(&case["day"]), &at_midnight, before.as_ref());
        assert_same(&serde_json::to_value(ours)?, &case["output"], "a day");
    }
    for case in section("coverages")? {
        let coverage: Option<SpendCoverage> = serde_json::from_value(case["coverage"].clone())?;
        let ours = add_spend_coverage(
            coverage.as_ref(),
            case["countedHours"].as_f64().unwrap_or(0.0),
            case["notCountedHours"].as_f64().unwrap_or(0.0),
            at(&case["countedFrom"])?,
        );
        assert_same(&serde_json::to_value(ours)?, &case["output"], "coverage");
    }
    for case in section("sameDays")? {
        assert_eq!(
            json!(same_day_last_month(text(&case["day"]))),
            case["output"],
            "{}",
            case["day"]
        );
    }
    for case in section("keys")? {
        let list = ou_openstack::price_list::read_price_list_text(text(&case["priceList"]));
        assert_eq!(
            json!(price_list_key(list.as_ref())),
            case["output"],
            "{}",
            case["priceList"]
        );
    }
    Ok(())
}
