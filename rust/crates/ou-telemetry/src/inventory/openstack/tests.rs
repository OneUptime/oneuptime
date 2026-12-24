//! What the batch folds into, beside what Node's own scan made of the same readings
//! (`tests/fixtures/node_openstack_parts.json`, written by Node's code at `9d77202ce4e`).

use super::*;
use crate::inventory::js::parse_js_date;
use crate::otlp_codec::{AnyValue, KeyValue};
use serde_json::json;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn labels_of(labels: &Value) -> Vec<KeyValue> {
    labels
        .as_object()
        .into_iter()
        .flatten()
        .map(|(key, value)| KeyValue {
            key: key.clone(),
            value: AnyValue::String(value.as_str().unwrap_or_default().to_string()),
        })
        .collect()
}

fn read(snapshot: &mut CloudSnapshot, at: DateTime<Utc>, metric: &str, value: f64, labels: Value) {
    let labels = labels_of(&labels);
    snapshot.observe(&Reading {
        scope: "",
        metric,
        value,
        observed_at: at,
        is_stale: false,
        labels: &labels,
    });
}

/// A part as Node's buffer entry says it.
fn as_node_says(part: &Part) -> Value {
    let number = |value: Option<f64>| value.map_or(Value::Null, js_number_value);
    json!({
        "kind": part.kind,
        "externalId": part.external_id,
        "name": part.name,
        "regionName": part.region_name,
        "availabilityZone": part.availability_zone,
        "hypervisorName": part.hypervisor_name,
        "openStackProjectId": part.openstack_project_id,
        "status": part.status,
        "statusObservedAt": part.status_observed_at.map(iso),
        "adminState": part.admin_state,
        "disabledReason": part.disabled_reason,
        "vcpuCapacity": number(part.vcpu_capacity),
        "vcpuAllocated": number(part.vcpu_allocated),
        "memoryCapacityBytes": number(part.memory_capacity_bytes),
        "memoryAllocatedBytes": number(part.memory_allocated_bytes),
        "diskCapacityBytes": number(part.disk_capacity_bytes),
        "diskAllocatedBytes": number(part.disk_allocated_bytes),
        "instanceCount": number(part.instance_count),
        "facts": part.facts,
        "observedAt": iso(part.observed_at),
    })
}

#[test]
fn reads_a_cloud_as_node_s_own_scan_did() -> TestResult {
    let node: Value = serde_json::from_str(include_str!(
        "../../../tests/fixtures/node_openstack_parts.json"
    ))?;
    let at = parse_js_date(node["observedAt"].as_str().unwrap_or_default()).unwrap_or_default();
    let mut snapshot = CloudSnapshot::default();
    for reading in node["readings"].as_array().into_iter().flatten() {
        read(
            &mut snapshot,
            at,
            reading["metric"].as_str().unwrap_or_default(),
            reading["value"].as_f64().unwrap_or(f64::NAN),
            reading["labels"].clone(),
        );
    }
    let scrapes: Vec<Value> = snapshot
        .scrapes
        .values()
        .map(|scrape| {
            json!({
                "service": scrape.service,
                "regionName": scrape.region_name,
                "answered": scrape.answered,
                "samples": scrape.samples.map(js_number_value),
                "seconds": scrape.seconds.map(js_number_value),
                "observedAt": iso(scrape.observed_at),
            })
        })
        .collect();
    let mut node_scrapes = node["scrapes"].as_array().cloned().unwrap_or_default();
    node_scrapes.sort_by_key(|scrape| {
        regional(
            scrape["regionName"].as_str(),
            scrape["service"].as_str().unwrap_or_default(),
        )
    });
    assert_eq!(scrapes, node_scrapes);

    let parts = snapshot.finish();
    let expected = node["parts"].as_array().cloned().unwrap_or_default();
    for expected in &expected {
        let part = parts
            .iter()
            .find(|part| {
                expected["kind"] == part.kind && expected["externalId"] == part.external_id.as_str()
            })
            .map(as_node_says);
        assert_eq!(part.as_ref(), Some(expected));
    }
    assert_eq!(parts.len(), expected.len());

    let mut hosts = finish::hosts_to_reconcile(&parts);
    hosts.sort();
    assert_eq!(json!(hosts), node["hostsToReconcile"]);
    let mut hosts = finish::hosts_with_part_readings(&parts);
    hosts.sort();
    assert_eq!(json!(hosts), node["hostsWithPartReadings"]);
    let routers: Vec<Value> = finish::routers_without_agents(&parts)
        .iter()
        .map(|router| {
            json!({
                "externalId": router.external_id,
                "agentsReportedBefore": iso(router.agents_reported_before),
            })
        })
        .collect();
    assert_eq!(json!(routers), node["routersWithoutAgents"]);
    assert_eq!(
        json!(finish::has_container_cluster_project_to_join(&parts)),
        node["joinsContainerClusterProjects"]
    );
    Ok(())
}

#[test]
fn keeps_the_newest_status_and_the_first_name() {
    let at = DateTime::<Utc>::from_timestamp_millis(1_790_298_600_000).unwrap_or_default();
    let mut snapshot = CloudSnapshot::default();
    let volume = |name: &str, status: &str| json!({ "id": "v1", "name": name, "status": status });
    let metric = "openstack_cinder_volume_gb";
    read(&mut snapshot, at, metric, 1.0, volume("data", "in-use"));
    let earlier = at - chrono::TimeDelta::minutes(1);
    read(&mut snapshot, earlier, metric, 1.0, volume("old", "error"));
    let parts = snapshot.finish();
    assert_eq!(parts.len(), 1);
    assert_eq!(parts[0].name.as_deref(), Some("data"));
    assert_eq!(parts[0].status.as_deref(), Some("in-use"));
    assert_eq!(parts[0].observed_at, at);
}

/// One CloudKitty that several regions share is kept for the region it was read for, and what was
/// kept for another of them goes away. The CloudKittys of two regions are both kept.
#[test]
fn a_cloudkitty_that_regions_share_is_kept_for_one_of_them() {
    let at = parse_js_date("2026-12-10T09:00:00.000Z").unwrap_or_default();
    let rated = |readings: &[(&str, f64, Option<&str>)]| {
        let mut snapshot = CloudSnapshot::default();
        for (region, value, sharing) in readings {
            let mut labels = json!({
                "openstack.region.name": region, "project_id": "p1", "period": "2026-12",
            });
            if let Some(sharing) = sharing {
                labels["regions"] = json!(sharing);
            }
            read(
                &mut snapshot,
                at,
                "openstack_cloudkitty_rated",
                *value,
                labels,
            );
        }
        let parts = snapshot.finish();
        parts.first().map(|part| json!(part.facts))
    };
    let of = |total: f64| json!({ "2026-12": { "total": total, "readAt": iso(at) } });
    let shared = Some("RegionOne,RegionTwo");
    for (readings, kept) in [
        (
            &[("RegionOne", 12.5, shared)][..],
            json!({ "rated:RegionOne": of(12.5), "rated:RegionTwo": null }),
        ),
        // A batch that still holds the report of an earlier version.
        (
            &[("RegionTwo", 12.5, None), ("RegionOne", 13.5, shared)],
            json!({ "rated:RegionOne": of(13.5), "rated:RegionTwo": null }),
        ),
        (
            &[("RegionOne", 12.5, None), ("RegionTwo", 7.5, None)],
            json!({ "rated:RegionOne": of(12.5), "rated:RegionTwo": of(7.5) }),
        ),
    ] {
        assert_eq!(rated(readings), Some(kept));
    }
}

#[test]
fn a_host_is_known_by_its_first_label_and_an_address_by_all_of_it() {
    assert_eq!(short_host_name(" compute1.lab.example "), "compute1");
    assert_eq!(short_host_name("compute1"), "compute1");
    assert_eq!(short_host_name("192.0.2.10"), "192.0.2.10");
    assert_eq!(short_host_name("fd00::1"), "fd00::1");
    assert_eq!(short_host_name(".hidden"), ".hidden");
    assert_eq!(short_host_name(""), "");
}

#[test]
fn holds_nothing_when_the_batch_says_nothing_of_the_cloud() {
    let mut inventory = OpenStackInventory::default();
    let cloud = inventory.clouds.entry("cloud".to_string()).or_default();
    read(cloud, Utc::now(), "node_load1", 1.0, json!({}));
    read(cloud, Utc::now(), "up", 1.0, json!({ "job": "node" }));
    assert!(inventory.is_empty());
}
