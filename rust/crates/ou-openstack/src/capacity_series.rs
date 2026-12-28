//! WHAT THE ALERT TEMPLATES READ, WRITTEN FROM THE SNAPSHOT (Node's
//! `Common/Types/OpenStack/OpenStackCapacitySeries.ts`).
//!
//! Whether a flavor fits, whether a zone can lose a host and when something fills up take every
//! host and flavor to work out, and no series a cloud sends says any of it. So the server writes
//! these itself from each cloud's snapshot, through the same ingest as everything else, so their
//! bill and retention are the cloud's. Only what can be said is written: a forecast with not
//! enough history has no series, and a flavor too large for every host has none.

use crate::capacity::HostFailureState;
use crate::capacity::HOST_FAILURE_RESOURCE_CLASSES;
use crate::capacity_snapshot::{
    is_flavor_offered, CapacityFlavorRow, CapacityPool, CapacityPoolKind, CapacitySnapshot,
    CapacityZone, ForecastScope, RESOURCE_IPV4, RESOURCE_STORAGE_BYTES,
};
use crate::forecast::Forecast;
use chrono::{DateTime, Utc};
use ou_kubernetes::js::number_value;
use serde_json::{json, Value};

/// What is allocated of what fills up (`OPENSTACK_CAPACITY_ALLOCATED_SERIES`).
pub const ALLOCATED_SERIES: &str = "openstack_capacity_allocated";
/// What can be allocated of it (`OPENSTACK_CAPACITY_TOTAL_SERIES`).
pub const TOTAL_SERIES: &str = "openstack_capacity_total";
/// Days until it is full (`OPENSTACK_CAPACITY_DAYS_UNTIL_FULL_SERIES`).
pub const DAYS_UNTIL_FULL_SERIES: &str = "openstack_capacity_days_until_full";
/// How many more of a flavor fit (`OPENSTACK_CAPACITY_FLAVOR_FITS_SERIES`).
pub const FLAVOR_FITS_SERIES: &str = "openstack_capacity_flavor_fits";
/// Whether a zone can lose a host (`OPENSTACK_CAPACITY_CAN_LOSE_A_HOST_SERIES`).
pub const CAN_LOSE_A_HOST_SERIES: &str = "openstack_capacity_can_lose_a_host";

/// What one forecast's series are told apart by (`OPENSTACK_CAPACITY_SCOPE_LABEL`).
pub const SCOPE_LABEL: &str = "capacity_scope";
/// `OPENSTACK_CAPACITY_NAME_LABEL`.
pub const NAME_LABEL: &str = "capacity_name";
/// `OPENSTACK_CAPACITY_ID_LABEL`.
pub const ID_LABEL: &str = "capacity_id";
/// `OPENSTACK_CAPACITY_RESOURCE_LABEL`.
pub const RESOURCE_LABEL: &str = "resourcetype";

/// The labels a forecast's history is read back by (`OPENSTACK_CAPACITY_SERIES_LABELS`).
pub const SERIES_LABELS: [&str; 4] = [SCOPE_LABEL, NAME_LABEL, ID_LABEL, RESOURCE_LABEL];

/// The attribute that says a series' region.
pub const REGION_ATTRIBUTE: &str = "openstack.region.name";

/// The scope the series are written under (`SCOPE_NAME`).
const SCOPE_NAME: &str = "oneuptime-openstack-capacity";

/// `getOpenStackCapacitySeriesKey`: one key per thing that fills up. The series are written
/// with these and history is read by them, so the two can't disagree.
pub fn series_key(
    region_name: Option<&str>,
    scope: Option<&str>,
    name: Option<&str>,
    id: Option<&str>,
    resource_class: Option<&str>,
) -> String {
    let part = |text: Option<&str>| Value::String(text.unwrap_or("").to_string());
    Value::Array(vec![
        part(region_name),
        part(scope),
        part(name),
        part(id),
        part(resource_class),
    ])
    .to_string()
}

/// Something that fills up (`OpenStackCapacitySeriesRow`).
#[derive(Debug, Clone, PartialEq)]
pub struct SeriesRow {
    /// Its key.
    pub key: String,
    /// Its region.
    pub region_name: Option<String>,
    /// What it is.
    pub scope: ForecastScope,
    /// Its name.
    pub name: String,
    /// Its id: a network's or a pool's; "" for a zone.
    pub id: String,
    /// The class.
    pub resource_class: String,
    /// What is allocated, lost and disabled hosts' too, since those instances exist.
    pub allocated: f64,
    /// What can be, from the hosts that can give.
    pub capacity: f64,
}

/// `getOpenStackCapacitySeriesRows`: everything a snapshot says fills up.
pub fn series_rows(zones: &[CapacityZone], pools: &[CapacityPool]) -> Vec<SeriesRow> {
    let mut rows = Vec::new();
    for zone in zones {
        let rollup = &zone.rollup;
        for resource in &rollup.resources {
            rows.push(SeriesRow {
                key: series_key(
                    rollup.region_name.as_deref(),
                    Some(ForecastScope::Zone.as_str()),
                    Some(&rollup.name),
                    Some(""),
                    Some(&resource.resource_class),
                ),
                region_name: rollup.region_name.clone(),
                scope: ForecastScope::Zone,
                name: rollup.name.clone(),
                id: String::new(),
                resource_class: resource.resource_class.clone(),
                allocated: resource.used + resource.used_on_other_hosts,
                capacity: resource.capacity,
            });
        }
    }
    for pool in pools {
        let resource_class = match pool.kind {
            CapacityPoolKind::ExternalIpPool => RESOURCE_IPV4,
            CapacityPoolKind::StoragePool => RESOURCE_STORAGE_BYTES,
        };
        let scope = ForecastScope::from(pool.kind);
        rows.push(SeriesRow {
            key: series_key(
                pool.region_name.as_deref(),
                Some(scope.as_str()),
                Some(&pool.name),
                Some(&pool.id),
                Some(resource_class),
            ),
            region_name: pool.region_name.clone(),
            scope,
            name: pool.name.clone(),
            id: pool.id.clone(),
            resource_class: resource_class.to_string(),
            allocated: pool.used,
            capacity: pool.capacity,
        });
    }
    rows
}

/// `isOpenStackFlavorWatched`: whether Flavor Can No Longer Be Placed has a say in it. Not one
/// nobody can ask for, not one too large for every host, and not one whose only room is on a
/// host someone disabled.
pub fn is_flavor_watched(flavor: &CapacityFlavorRow) -> bool {
    is_flavor_offered(flavor)
        && !flavor.is_too_large_for_every_host
        && !flavor.is_only_on_disabled_hosts
}

/// `{ key, value: { stringValue } }`.
fn attribute(key: &str, value: &str) -> Value {
    json!({ "key": key, "value": { "stringValue": value } })
}

/// `dataPoint`: an empty label is no label, as the collector does.
fn data_point(
    region_name: Option<&str>,
    labels: &[(&str, &str)],
    value: f64,
    now: DateTime<Utc>,
) -> Value {
    let mut attributes: Vec<Value> = labels
        .iter()
        .filter(|(_, value)| !value.is_empty())
        .map(|(key, value)| attribute(key, value))
        .collect();
    if let Some(region_name) = region_name.filter(|region| !region.is_empty()) {
        attributes.push(attribute(REGION_ATTRIBUTE, region_name));
    }
    attributes.push(attribute("openstack_service", "placement"));
    json!({
        "attributes": attributes,
        "timeUnixNano": format!("{}000000", now.timestamp_millis()),
        "asDouble": number_value(value),
    })
}

/// The labels of something that fills up.
fn scope_labels<'a>(
    scope: &'a str,
    name: &'a str,
    id: &'a str,
    resource_class: &'a str,
) -> [(&'static str, &'a str); 4] {
    [
        (SCOPE_LABEL, scope),
        (NAME_LABEL, name),
        (ID_LABEL, id),
        (RESOURCE_LABEL, resource_class),
    ]
}

/// `buildOpenStackCapacityResourceMetrics`: the series a snapshot says, as one OTLP/JSON
/// `resourceMetrics` entry of the cloud (none when it says nothing).
pub fn capacity_resource_metrics(
    cloud_name: &str,
    now: DateTime<Utc>,
    snapshot: &CapacitySnapshot,
) -> Vec<Value> {
    let rows = series_rows(&snapshot.zones, &snapshot.pools);

    let allocated: Vec<Value> = rows
        .iter()
        .map(|row| {
            data_point(
                row.region_name.as_deref(),
                &scope_labels(row.scope.as_str(), &row.name, &row.id, &row.resource_class),
                row.allocated,
                now,
            )
        })
        .collect();
    let total: Vec<Value> = rows
        .iter()
        .map(|row| {
            data_point(
                row.region_name.as_deref(),
                &scope_labels(row.scope.as_str(), &row.name, &row.id, &row.resource_class),
                row.capacity,
                now,
            )
        })
        .collect();

    let days_until_full: Vec<Value> = snapshot
        .forecasts
        .iter()
        .filter_map(|row| {
            let days = match row.forecast {
                Forecast::Full => 0.0,
                Forecast::Days { days } => days,
                Forecast::NotGrowing | Forecast::NotEnoughHistory => return None,
            };
            Some(data_point(
                row.region_name.as_deref(),
                &scope_labels(row.scope.as_str(), &row.name, &row.id, &row.resource_class),
                days,
                now,
            ))
        })
        .collect();

    let flavor_fits: Vec<Value> = snapshot
        .flavors
        .iter()
        .filter(|flavor| is_flavor_watched(flavor))
        .map(|flavor| {
            let source = match flavor.source {
                crate::capacity_snapshot::FlavorFitSource::Placement => "placement",
                crate::capacity_snapshot::FlavorFitSource::Inventories => "inventories",
            };
            data_point(
                flavor.region_name.as_deref(),
                &[
                    ("flavor_id", &flavor.id),
                    ("flavor", &flavor.name),
                    ("source", source),
                ],
                flavor.fits,
                now,
            )
        })
        .collect();

    let mut can_lose_a_host: Vec<Value> = Vec::new();
    for zone in &snapshot.zones {
        if !matches!(
            zone.headroom.state,
            HostFailureState::CanLoseAHost | HostFailureState::CannotLoseAHost
        ) {
            continue;
        }
        for resource in &zone.headroom.resources {
            if HOST_FAILURE_RESOURCE_CLASSES.contains(&resource.resource_class.as_str()) {
                can_lose_a_host.push(data_point(
                    zone.rollup.region_name.as_deref(),
                    &[
                        ("availability_zone", &zone.rollup.name),
                        (RESOURCE_LABEL, &resource.resource_class),
                    ],
                    if resource.short_by > 0.0 { 0.0 } else { 1.0 },
                    now,
                ));
            }
        }
    }

    let gauge = |name: &str, description: &str, points: Vec<Value>| json!({ "name": name, "description": description, "gauge": { "dataPoints": points } });
    let metrics: Vec<Value> = [
        (
            ALLOCATED_SERIES,
            "What is allocated of what fills up: a zone's resource class, an external network's IPv4 addresses, or a storage pool's bytes.",
            allocated,
        ),
        (
            TOTAL_SERIES,
            "What can be allocated of it, from the hosts that can give.",
            total,
        ),
        (
            DAYS_UNTIL_FULL_SERIES,
            "How many days until it is full, at its growth over the last week. Absent with too little history to tell.",
            days_until_full,
        ),
        (
            FLAVOR_FITS_SERIES,
            "How many more of a flavor fit, counted host by host.",
            flavor_fits,
        ),
        (
            CAN_LOSE_A_HOST_SERIES,
            "1 when a zone could lose its largest host and still fit what runs on it.",
            can_lose_a_host,
        ),
    ]
    .into_iter()
    .filter(|(_, _, points)| !points.is_empty())
    .map(|(name, description, points)| gauge(name, description, points))
    .collect();

    if metrics.is_empty() {
        return Vec::new();
    }

    vec![json!({
        "resource": { "attributes": [attribute("openstack.cloud.name", cloud_name)] },
        "scopeMetrics": [{ "scope": { "name": SCOPE_NAME }, "metrics": metrics }],
    })]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_is_the_json_of_its_parts() {
        assert_eq!(
            series_key(
                Some("RegionOne"),
                Some("zone"),
                Some("nova"),
                None,
                Some("VCPU")
            ),
            r#"["RegionOne","zone","nova","","VCPU"]"#
        );
        assert_eq!(
            series_key(None, None, Some("a\"b"), None, None),
            r#"["","","a\"b","",""]"#
        );
    }
}
