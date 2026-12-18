//! ONE CLOUD'S CAPACITY, WORKED OUT (Node's `Common/Server/Utils/OpenStack/OpenStackCapacityRefresh.ts`),
//! from what `OpenStack:RefreshCapacity` read of it.
//!
//! The inventory's rows are one read a run. What takes more goes less often and is kept from
//! run to run: instances by host ([`crate::capacity_snapshot::MISMATCH_EVERY_MINUTES`]), and the
//! metric store's history and what hosts really use
//! ([`crate::capacity_snapshot::FORECAST_EVERY_MINUTES`]). Each part that can't be read leaves
//! what was last known, so a slow metric store doesn't cost a page its flavors.

use crate::capacity::{
    overcommit, CapacityHost, HostRealUsage, InstancesOnHost, OvercommitReading,
};
use crate::capacity_series::series_rows;
use crate::capacity_snapshot::{
    build_capacity_snapshot, current_mismatches, read_capacity_external_network,
    read_capacity_flavor, read_capacity_host, read_capacity_storage_pool, CapacityFlavor,
    CapacityForecastRow, CapacityMismatchRow, CapacityPool, CapacitySnapshot, ResourceRow,
    SnapshotInputs,
};
use crate::forecast::{capacity_forecasts, GrowthSample};
use crate::health_rules::{HYPERVISOR_CPU_SATURATED_PERCENT, HYPERVISOR_MEMORY_PRESSURE_PERCENT};
use crate::js::iso;
use chrono::{DateTime, Utc};
use ou_kubernetes::js_builtins::date_parse;
use serde_json::Value;
use std::collections::HashMap;

/// What a day's real usage is read over, in hours (`REAL_USAGE_WINDOW_HOURS`): a host's peak
/// is its day's.
pub const REAL_USAGE_WINDOW_HOURS: i64 = 24;
/// The most rows that read holds (`REAL_USAGE_READ_ROW_LIMIT`).
pub const REAL_USAGE_READ_ROW_LIMIT: u32 = 20_000;
/// The most rows of a week's history one read holds: a thing that fills up an hour, for a
/// week (`FORECAST_READ_ROW_LIMIT`).
pub const FORECAST_READ_ROW_LIMIT: u32 = 50_000;

/// `isDue`: whether what was last done at `last_at` is due again, every `every_minutes`.
pub fn is_due(last_at: Option<&str>, every_minutes: i64, now: DateTime<Utc>) -> bool {
    let Some(last_at) = last_at.filter(|last_at| !last_at.is_empty()) else {
        return true;
    };
    date_parse(last_at).is_none_or(|last| now.timestamp_millis() - last >= every_minutes * 60_000)
}

/// What a cloud's capacity is worked out from (`OpenStackCapacityRows`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CapacityRows {
    /// Its hypervisors.
    pub hypervisors: Vec<ResourceRow>,
    /// Its Placement providers: the bare metal nodes.
    pub bare_metal_providers: Vec<ResourceRow>,
    /// Its flavors.
    pub flavors: Vec<ResourceRow>,
    /// Its storage pools.
    pub storage_pools: Vec<ResourceRow>,
    /// Its external networks.
    pub external_networks: Vec<ResourceRow>,
}

/// What the cloud's last snapshot says that this run carries on from.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PreviousSnapshot {
    /// When its allocations were last checked.
    pub mismatches_checked_at: Option<String>,
    /// When its forecasts were last read.
    pub forecasts_read_at: Option<String>,
    /// Its flavors' instance counts, keyed `<region>/<flavor id>`.
    pub flavor_instance_counts: HashMap<String, f64>,
    /// Its allocations that went on disagreeing.
    pub mismatches: Vec<CapacityMismatchRow>,
    /// Its zones' overcommit readings, keyed `<region>/<zone>`.
    pub zone_overcommit: HashMap<String, Vec<OvercommitReading>>,
    /// Its forecasts.
    pub forecasts: Vec<CapacityForecastRow>,
}

/// The rows of `value[name]` that read as `T`, each that does not left out.
fn rows_of<T: serde::de::DeserializeOwned>(value: &Value, name: &str) -> Vec<T> {
    value
        .get(name)
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(|row| serde_json::from_value(row.clone()).ok())
                .collect()
        })
        .unwrap_or_default()
}

/// `previous?.<name>`, as text.
fn text_of(value: &Value, name: &str) -> Option<String> {
    value.get(name).and_then(Value::as_str).map(str::to_string)
}

impl PreviousSnapshot {
    /// What a cloud's `capacitySnapshot` says, read as Node read it; a snapshot of another
    /// shape (one this server wrote before the job was ported) says what it can, and a part
    /// of it that reads as nothing is read again.
    pub fn from_value(value: Option<&Value>) -> Self {
        let Some(value) = value.filter(|value| value.is_object()) else {
            return Self::default();
        };
        let region_and = |row: &Value, name: &str| -> Option<String> {
            let part = row.get(name)?.as_str()?;
            let region = row.get("regionName").and_then(Value::as_str).unwrap_or("");
            Some(format!("{region}/{part}"))
        };
        let mut flavor_instance_counts = HashMap::new();
        for flavor in value
            .get("flavors")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(key) = region_and(flavor, "id") {
                let count = flavor
                    .get("instanceCount")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                flavor_instance_counts.insert(key, count);
            }
        }
        let mut zone_overcommit = HashMap::new();
        for zone in value
            .get("zones")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(key) = region_and(zone, "name") {
                zone_overcommit.insert(key, rows_of(zone, "overcommit"));
            }
        }
        Self {
            mismatches_checked_at: text_of(value, "mismatchesCheckedAt"),
            forecasts_read_at: text_of(value, "forecastsReadAt"),
            flavor_instance_counts,
            mismatches: rows_of(value, "mismatches"),
            zone_overcommit,
            forecasts: rows_of(value, "forecasts"),
        }
    }
}

/// One host's peak of one metric over the day, as the metric store answered a read grouped by
/// the host's name (`hostname`).
#[derive(Debug, Clone, PartialEq)]
pub struct HostPeak {
    /// The host, as the metric names it.
    pub host: Option<String>,
    /// Its peak.
    pub value: f64,
}

/// What `readRealUsage` makes of its two reads: each host's CPU and memory peaks, by its short
/// name, the last of a short name winning.
pub fn real_usage_from_peaks(
    cpu: &[HostPeak],
    memory: &[HostPeak],
) -> HashMap<String, HostRealUsage> {
    let by_host = |peaks: &[HostPeak]| {
        let mut values: Vec<(String, f64)> = Vec::new();
        for peak in peaks {
            let Some(host) = peak.host.as_deref() else {
                continue;
            };
            if !peak.value.is_finite() {
                continue;
            }
            let name = crate::health_rules::short_host_name(Some(host));
            match values.iter_mut().find(|(known, _)| *known == name) {
                Some(entry) => entry.1 = peak.value,
                None => values.push((name, peak.value)),
            }
        }
        values
    };
    let cpu = by_host(cpu);
    let memory = by_host(memory);
    let mut usage: HashMap<String, HostRealUsage> = HashMap::new();
    for (host, value) in &cpu {
        usage.entry(host.clone()).or_default().cpu_percent = Some(*value);
    }
    for (host, value) in &memory {
        usage.entry(host.clone()).or_default().memory_percent = Some(*value);
    }
    usage
}

/// What a refresh read beyond the cloud's rows: each `None` when it was not due, or could not
/// be read, and the last known stands.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RefreshReads {
    /// How many instances of each flavor each host holds.
    pub instances: Option<Vec<InstancesOnHost>>,
    /// What each host really uses, by its short name.
    pub real_usage: Option<HashMap<String, HostRealUsage>>,
}

/// The first part of `OpenStackCapacityRefresh.refresh`: a cloud's snapshot from its rows and
/// what was read beside them, before its forecasts are read again.
pub fn refresh_snapshot(
    rows: &CapacityRows,
    previous: &PreviousSnapshot,
    reads: &RefreshReads,
    now: DateTime<Utc>,
) -> CapacitySnapshot {
    let hosts: Vec<CapacityHost> = rows.hypervisors.iter().map(read_capacity_host).collect();
    let bare_metal_providers: Vec<CapacityHost> = rows
        .bare_metal_providers
        .iter()
        .map(read_capacity_host)
        .collect();

    let instances_of_flavor: HashMap<String, f64> = match &reads.instances {
        Some(instances) => {
            let mut counts: HashMap<String, f64> = HashMap::new();
            for row in instances {
                let key = format!(
                    "{}/{}",
                    row.region_name.as_deref().unwrap_or(""),
                    row.flavor_id.as_deref().unwrap_or("")
                );
                *counts.entry(key).or_insert(0.0) += row.count;
            }
            counts
        }
        // Between reads of every instance, what was last counted is near enough to rank
        // flavors by.
        None => previous.flavor_instance_counts.clone(),
    };

    let flavors: Vec<CapacityFlavor> = rows
        .flavors
        .iter()
        .map(|row| {
            let mut flavor = read_capacity_flavor(row, 0.0);
            let key = format!(
                "{}/{}",
                flavor.region_name.as_deref().unwrap_or(""),
                flavor.id
            );
            flavor.instance_count =
                crate::capacity::or_zero(instances_of_flavor.get(&key).copied());
            flavor
        })
        .collect();

    let pools: Vec<CapacityPool> = rows
        .storage_pools
        .iter()
        .filter_map(read_capacity_storage_pool)
        .chain(
            rows.external_networks
                .iter()
                .filter_map(read_capacity_external_network),
        )
        .collect();

    let (mismatches, mismatches_checked_at) = match &reads.instances {
        None => (
            previous.mismatches.clone(),
            previous
                .mismatches_checked_at
                .clone()
                .filter(|at| !at.is_empty()),
        ),
        Some(instances) => (
            current_mismatches(&hosts, &flavors, instances, &previous.mismatches, now),
            Some(iso(now)),
        ),
    };

    let overcommit_of = |zone_hosts: &[&CapacityHost]| -> Vec<OvercommitReading> {
        if let Some(usage) = &reads.real_usage {
            return overcommit(
                zone_hosts,
                usage,
                HYPERVISOR_CPU_SATURATED_PERCENT,
                HYPERVISOR_MEMORY_PRESSURE_PERCENT,
            );
        }
        zone_hosts
            .first()
            .and_then(|first| {
                previous.zone_overcommit.get(&format!(
                    "{}/{}",
                    first.region_name.as_deref().unwrap_or(""),
                    first.zone.as_deref().unwrap_or("")
                ))
            })
            .cloned()
            .unwrap_or_default()
    };

    build_capacity_snapshot(SnapshotInputs {
        hosts: &hosts,
        bare_metal_providers: &bare_metal_providers,
        flavors: &flavors,
        pools: &pools,
        forecasts: previous.forecasts.clone(),
        forecasts_read_at: previous.forecasts_read_at.clone(),
        mismatches,
        mismatches_checked_at,
        overcommit_of: Some(&overcommit_of),
        now,
    })
}

/// `withForecasts`: the snapshot with a forecast of each thing it says fills up, from a week
/// of its allocated series (`history_by_key`, by [`crate::capacity_series::series_key`]).
pub fn with_forecasts(
    snapshot: CapacitySnapshot,
    history_by_key: &HashMap<String, Vec<GrowthSample>>,
    now: DateTime<Utc>,
) -> CapacitySnapshot {
    let forecasts = capacity_forecasts(
        &series_rows(&snapshot.zones, &snapshot.pools),
        history_by_key,
    );
    CapacitySnapshot {
        forecasts,
        forecasts_read_at: Some(iso(now)),
        ..snapshot
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use serde_json::json;

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc.timestamp_opt(0, 0).single().unwrap_or_default())
    }

    #[test]
    fn what_is_read_less_often_is_due_on_its_own_schedule() {
        let now = at("2026-12-18T12:00:00.000Z");
        assert!(is_due(None, 15, now));
        assert!(is_due(Some(""), 15, now));
        assert!(is_due(Some("not a date"), 15, now));
        assert!(is_due(Some("2026-12-18T11:45:00.000Z"), 15, now));
        assert!(!is_due(Some("2026-12-18T11:45:00.001Z"), 15, now));
    }

    #[test]
    fn a_snapshot_of_another_shape_says_what_it_can() {
        // As this server wrote one before the job was ported.
        let old = json!({
            "zones": [{ "regionName": "RegionOne", "name": "nova", "overcommit": {} }],
            "flavors": [{ "externalId": "1", "name": "m1.small", "activeInstances": 3 }],
            "forecasts": [], "forecastsReadAt": null, "mismatches": [], "mismatchesCheckedAt": null
        });
        let previous = PreviousSnapshot::from_value(Some(&old));
        assert_eq!(previous.forecasts_read_at, None);
        assert!(previous.flavor_instance_counts.is_empty());
        assert_eq!(
            previous.zone_overcommit.get("RegionOne/nova"),
            Some(&Vec::new())
        );
        assert_eq!(
            PreviousSnapshot::from_value(Some(&json!([]))),
            PreviousSnapshot::default()
        );
    }
}
