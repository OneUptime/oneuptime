//! The waste rules beside what Node's own code answered for the same inputs:
//! `tests/fixtures/node_waste.json.gz` was written by running `OpenStackUsageRefresh.readWaste` of
//! the Node server (`9d77202ce4e`) with its three reads stubbed, over seeded random clouds: their
//! hypervisors, flavors and instances by host, and the volumes, floating IPs, shut-off instances,
//! images and snapshots each rule reads, with every form a row's dates and facts come in.

use chrono::{DateTime, Utc};
use ou_kubernetes::js_builtins::{date_parse, value_to_number};
use ou_openstack::capacity::InstancesOnHost;
use ou_openstack::capacity_refresh::CapacityRows;
use ou_openstack::capacity_snapshot::ResourceRow;
use ou_openstack::price_list::read_price_list;
use ou_openstack::usage::UsageRows;
use ou_openstack::waste::{read_waste, WasteRow, WasteRows};
use serde_json::Value;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const NODE: &[u8] = include_bytes!("fixtures/node_waste.json.gz");

fn cases() -> Result<Vec<Value>, Box<dyn std::error::Error>> {
    let node: Value = serde_json::from_reader(flate2::read::GzDecoder::new(NODE))?;
    let cases = node["cases"].as_array().cloned().unwrap_or_default();
    if cases.is_empty() {
        return Err("the fixture has no cases".into());
    }
    Ok(cases)
}

fn at(value: &Value) -> Result<DateTime<Utc>, Box<dyn std::error::Error>> {
    Ok(DateTime::parse_from_rfc3339(value.as_str().ok_or("a date")?)?.with_timezone(&Utc))
}

fn text(value: &Value) -> Option<String> {
    value.as_str().map(str::to_string)
}

/// A row as the database gives it: dates as times, the size as `Number` reads it.
fn waste_row(value: &Value) -> WasteRow {
    WasteRow {
        external_id: text(&value["externalId"]).unwrap_or_default(),
        name: text(&value["name"]),
        region_name: text(&value["regionName"]),
        open_stack_project_id: text(&value["openStackProjectId"]),
        status: text(&value["status"]),
        state_changed_at: value["stateChangedAt"].as_str().and_then(date_parse),
        created_at: value["createdAt"].as_str().and_then(date_parse),
        disk_capacity_bytes: value.get("diskCapacityBytes").map(value_to_number),
        facts: value.get("facts").cloned(),
    }
}

fn waste_rows(value: &Value) -> WasteRows {
    let rows = |name: &str| -> Vec<WasteRow> {
        value[name]
            .as_array()
            .into_iter()
            .flatten()
            .map(waste_row)
            .collect()
    };
    let ids = |name: &str| -> Vec<Option<String>> {
        value[name]
            .as_array()
            .into_iter()
            .flatten()
            .map(text)
            .collect()
    };
    WasteRows {
        volumes: rows("volumes"),
        floating_ips: rows("floatingIps"),
        instances: rows("instances"),
        images: rows("images"),
        snapshots: rows("snapshots"),
        instance_image_ids: ids("instanceImageIds"),
        volume_image_ids: ids("volumeImageIds"),
        instances_not_saying: value["instancesNotSaying"].as_f64().unwrap_or(0.0),
        snapshot_row_count: value["snapshotRowCount"].as_f64().unwrap_or(0.0),
    }
}

fn resource_rows(value: &Value) -> Result<Vec<ResourceRow>, serde_json::Error> {
    serde_json::from_value(value.clone())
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

#[test]
fn every_rule_names_what_node_named() -> TestResult {
    let mut failures = Vec::new();
    let mut named = 0;
    for (index, case) in cases()?.iter().enumerate() {
        let capacity = CapacityRows {
            hypervisors: resource_rows(&case["capacityRows"]["hypervisors"])?,
            flavors: resource_rows(&case["capacityRows"]["flavors"])?,
            ..CapacityRows::default()
        };
        let instances: Option<Vec<InstancesOnHost>> =
            serde_json::from_value(case["instancesOnHosts"].clone())?;
        let usage_rows: UsageRows = serde_json::from_value(case["usageRows"].clone())?;
        let price_list = read_price_list(Some(&case["priceList"]));
        let findings = read_waste(
            &waste_rows(&case["wasteRows"]),
            &capacity,
            instances.as_deref(),
            &usage_rows,
            price_list.as_ref(),
            at(&case["now"])?,
        );
        named += findings.iter().map(|finding| finding.count).sum::<usize>();
        let mut found = Vec::new();
        differences(
            &serde_json::to_value(&findings)?,
            &case["output"],
            "",
            &mut found,
        );
        if !found.is_empty() {
            failures.push(format!("case {index}: {}", found.join("\n  ")));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    // The fixture names things under every rule, or it would show little.
    assert!(named > 10_000, "only {named} named");
    Ok(())
}
