//! The waste rules beside what Node's own code answered for the same inputs:
//! `tests/fixtures/node_waste.json.gz` was written by running `OpenStackUsageRefresh.readWaste` of
//! the Node server (`9d77202ce4e`) with its three reads stubbed, over seeded random clouds: their
//! hypervisors, flavors and instances by host, and the volumes, floating IPs, shut-off instances,
//! images and snapshots each rule reads, with every form a row's dates and facts come in.
use crate::common::{at, differences, fixture, resource_rows, waste_rows, TestResult};
use ou_openstack::capacity::InstancesOnHost;
use ou_openstack::capacity_refresh::CapacityRows;
use ou_openstack::price_list::read_price_list_text;
use ou_openstack::usage::UsageRows;
use ou_openstack::waste::read_waste;
use serde_json::Value;

const NODE: &[u8] = include_bytes!("../fixtures/node_waste.json.gz");

fn cases() -> Result<Vec<Value>, Box<dyn std::error::Error>> {
    let cases = fixture(NODE)?["cases"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    if cases.is_empty() {
        return Err("the fixture has no cases".into());
    }
    Ok(cases)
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
        let price_list = read_price_list_text(&case["priceList"].to_string());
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
