//! WHAT THE CAPACITY PAGE READS, ALL OF IT, IN ONE ROW (Node's
//! `Common/Types/OpenStack/OpenStackCapacitySnapshot.ts`).
//!
//! A large cloud's capacity takes every hypervisor and flavor to work out, and the page should
//! not have to. So a worker works it out every couple of minutes from the rows the inventory
//! holds, and keeps the answer on the cloud (`capacitySnapshot`). A page, a CSV export and an
//! alert all read that one answer, however large the cloud is.
//!
//! What only a page reads of a snapshot (its shortages, its headline) is the Dashboard's.

use crate::capacity::{
    allocation_mismatches, capacity_rollup, flavor_fit, flavor_request, host_failure_headroom,
    host_state, inventory_free, js_max, parse_resources_query, read_inventories,
    serialize_number_record, zone_key, CapacityHost, CapacityRollup, CapacityScope, FlavorRequest,
    FlavorSize, HostAllocationMismatch, HostFailureHeadroom, HostState, InstancesOnHost,
    OrderedMap, OvercommitReading,
};
use crate::forecast::Forecast;
use crate::health_rules::percent_of;
use crate::js::{iso, non_empty, to_number_or_null};
use chrono::{DateTime, Utc};
use ou_kubernetes::js_builtins::{
    date_parse, locale_compare_default, locale_compare_numeric, serialize_number,
    serialize_optional_number, trim, JsRecord,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::cmp::Ordering;
use std::collections::HashMap;

/// The most flavors a snapshot holds (`OPENSTACK_CAPACITY_FLAVOR_LIMIT`).
pub const FLAVOR_LIMIT: usize = 200;
/// The most aggregates (`OPENSTACK_CAPACITY_AGGREGATE_LIMIT`).
pub const AGGREGATE_LIMIT: usize = 100;
/// The most hosts it lists as not counted (`OPENSTACK_CAPACITY_HOST_LIST_LIMIT`).
pub const HOST_LIST_LIMIT: usize = 50;
/// The most allocation mismatches (`OPENSTACK_CAPACITY_MISMATCH_LIMIT`).
pub const MISMATCH_LIMIT: usize = 100;
/// The most bare metal classes (`OPENSTACK_CAPACITY_BARE_METAL_CLASS_LIMIT`).
pub const BARE_METAL_CLASS_LIMIT: usize = 100;

/// How long what Placement last said of a flavor is what the page says, in minutes
/// (`OPENSTACK_PLACEMENT_ANSWER_TRUSTED_MINUTES`): past it the probe has stopped asking.
pub const PLACEMENT_ANSWER_TRUSTED_MINUTES: i64 = 6 * 60;

/// How often a snapshot's forecasts are read again, in minutes
/// (`OPENSTACK_CAPACITY_FORECAST_EVERY_MINUTES`).
pub const FORECAST_EVERY_MINUTES: i64 = 30;
/// How often its allocation mismatches are (`OPENSTACK_CAPACITY_MISMATCH_EVERY_MINUTES`).
pub const MISMATCH_EVERY_MINUTES: i64 = 15;

/// What a forecast reads, in hours: a week (`OPENSTACK_CAPACITY_FORECAST_WINDOW_HOURS`).
pub const FORECAST_WINDOW_HOURS: i64 = 7 * 24;
/// And a day at least before it says anything (`OPENSTACK_CAPACITY_FORECAST_MINIMUM_HOURS`).
pub const FORECAST_MINIMUM_HOURS: f64 = 24.0;

/// What fills up with no resource class of its own: an external network's IPv4 addresses
/// (`OPENSTACK_CAPACITY_RESOURCE_IPV4`).
pub const RESOURCE_IPV4: &str = "IPV4_ADDRESS";
/// And a storage pool's bytes (`OPENSTACK_CAPACITY_RESOURCE_STORAGE_BYTES`).
pub const RESOURCE_STORAGE_BYTES: &str = "STORAGE_BYTES";

const BYTES_PER_MIB: f64 = 1024.0 * 1024.0;
const BYTES_PER_GIB: f64 = 1024.0 * 1024.0 * 1024.0;

/// One `OpenStackResource` row, with the columns capacity reads (Node's
/// `OpenStackResourceService.getCapacityRows`, numbers as `toRowWithNumbers` made them).
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceRow {
    /// Its id in the cloud.
    #[serde(default)]
    pub external_id: Option<String>,
    /// Its name.
    #[serde(default)]
    pub name: Option<String>,
    /// Its region.
    #[serde(default)]
    pub region_name: Option<String>,
    /// Its availability zone.
    #[serde(default)]
    pub availability_zone: Option<String>,
    /// A hypervisor's name, or an instance's host.
    #[serde(default)]
    pub hypervisor_name: Option<String>,
    /// Its status.
    #[serde(default)]
    pub status: Option<String>,
    /// Whether someone disabled it.
    #[serde(default)]
    pub admin_state: Option<String>,
    /// The instances on it.
    #[serde(default)]
    pub instance_count: Option<f64>,
    /// Its vCPUs.
    #[serde(default)]
    pub vcpu_capacity: Option<Value>,
    /// Its memory, in bytes.
    #[serde(default)]
    pub memory_capacity_bytes: Option<Value>,
    /// Its disk, in bytes.
    #[serde(default)]
    pub disk_capacity_bytes: Option<Value>,
    /// What is allocated of its disk, in bytes.
    #[serde(default)]
    pub disk_allocated_bytes: Option<Value>,
    /// Everything else it says.
    #[serde(default)]
    pub facts: Option<Value>,
}

impl ResourceRow {
    /// `row.facts || {}`, as an object.
    fn facts(&self) -> Option<&Map<String, Value>> {
        self.facts.as_ref().and_then(Value::as_object)
    }

    /// `textFact`: a fact that is text, or "".
    fn text_fact(&self, name: &str) -> &str {
        self.facts()
            .and_then(|facts| facts.get(name))
            .and_then(Value::as_str)
            .unwrap_or("")
    }
}

/// `readOpenStackCapacityHost`: a hypervisor's or a bare metal provider's row as capacity
/// reads it.
pub fn read_capacity_host(row: &ResourceRow) -> CapacityHost {
    CapacityHost {
        name: non_empty(row.hypervisor_name.as_deref())
            .or(non_empty(row.name.as_deref()))
            .unwrap_or("")
            .to_string(),
        region_name: non_empty(row.region_name.as_deref()).map(str::to_string),
        zone: non_empty(row.availability_zone.as_deref()).map(str::to_string),
        aggregates: row
            .text_fact("aggregates")
            .split(',')
            .map(trim)
            .filter(|name| !name.is_empty())
            .map(str::to_string)
            .collect(),
        state: host_state(row.status.as_deref(), row.admin_state.as_deref()),
        instance_count: crate::capacity::or_zero(row.instance_count),
        inventories: read_inventories(row.facts()),
    }
}

/// What Placement said of a flavor the last time the probe asked
/// (`OpenStackPlacementAnswer & { askedAt }`).
#[derive(Debug, Clone, PartialEq)]
pub struct PlacementAnswer {
    /// When it was asked.
    pub asked_at: String,
    /// Room for this many, host by host.
    pub fits: f64,
    /// The hosts with room.
    pub hosts_with_room: f64,
    /// Placement answered with as many candidates as it was asked for: there may be more.
    pub is_capped: bool,
    /// By zone, as the probe wrote it.
    pub by_zone: Value,
    /// By aggregate, as the probe wrote it.
    pub by_aggregate: Value,
}

/// Whether JavaScript reads a JSON value as true.
fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// `value || {}`.
fn or_empty_object(value: Option<&Value>) -> Value {
    value
        .filter(|value| is_truthy(value))
        .cloned()
        .unwrap_or_else(|| Value::Object(Map::new()))
}

/// `readOpenStackPlacementAnswer`.
pub fn read_placement_answer(facts: Option<&Map<String, Value>>) -> Option<PlacementAnswer> {
    let answer = facts?.get("placementAnswer")?.as_object()?;
    let asked_at = answer.get("askedAt")?.as_str()?;
    let fits = to_number_or_null(answer.get("fits"))?;
    Some(PlacementAnswer {
        asked_at: asked_at.to_string(),
        fits,
        hosts_with_room: to_number_or_null(answer.get("hostsWithRoom")).unwrap_or(0.0),
        is_capped: answer.get("isCapped") == Some(&Value::Bool(true)),
        by_zone: or_empty_object(answer.get("byZone")),
        by_aggregate: or_empty_object(answer.get("byAggregate")),
    })
}

/// A flavor as capacity reads it (`OpenStackCapacityFlavor`).
#[derive(Debug, Clone, PartialEq)]
pub struct CapacityFlavor {
    /// Its id in its region.
    pub id: String,
    /// Its name.
    pub name: String,
    /// Its region.
    pub region_name: Option<String>,
    /// What it asks Placement for.
    pub request: FlavorRequest,
    /// Whether anyone can ask for it; `None` when not known.
    pub is_public: Option<bool>,
    /// Whether it is disabled.
    pub is_disabled: bool,
    /// The instances that run it.
    pub instance_count: f64,
    /// What Placement last said of it.
    pub placement_answer: Option<PlacementAnswer>,
}

/// `readOpenStackCapacityFlavor`: what a Flavor row asks Placement for. The probe works it
/// out from Nova's own answer and says so in its row (`placementResources`); the agent's
/// exporter says only vCPUs, RAM and disk.
pub fn read_capacity_flavor(row: &ResourceRow, instance_count: f64) -> CapacityFlavor {
    let prefix = format!(
        "{}/",
        non_empty(row.region_name.as_deref()).unwrap_or("default")
    );
    let external_id = row.external_id.as_deref().unwrap_or("");
    let id = external_id.strip_prefix(&prefix).unwrap_or(external_id);
    let resources = parse_resources_query(Some(row.text_fact("placementResources")));
    let traits = |name: &str| -> Vec<String> {
        row.text_fact(name)
            .split(',')
            .map(trim)
            .filter(|name| !name.is_empty())
            .map(str::to_string)
            .collect()
    };
    let memory = to_number_or_null(row.memory_capacity_bytes.as_ref());
    let disk = to_number_or_null(row.disk_capacity_bytes.as_ref());
    let request = if resources.is_empty() {
        flavor_request(&FlavorSize {
            vcpus: to_number_or_null(row.vcpu_capacity.as_ref()),
            ram_mib: memory.map(|bytes| bytes / BYTES_PER_MIB),
            disk_gib: disk.map(|bytes| bytes / BYTES_PER_GIB),
            ..FlavorSize::default()
        })
    } else {
        FlavorRequest {
            resources,
            required_traits: traits("placementRequired"),
            forbidden_traits: traits("placementForbidden"),
        }
    };
    let facts = row.facts();
    CapacityFlavor {
        id: id.to_string(),
        name: non_empty(row.name.as_deref()).unwrap_or(id).to_string(),
        region_name: non_empty(row.region_name.as_deref()).map(str::to_string),
        request,
        is_public: facts
            .and_then(|facts| facts.get("isPublic"))
            .and_then(Value::as_bool),
        is_disabled: facts.and_then(|facts| facts.get("isDisabled")) == Some(&Value::Bool(true)),
        instance_count,
        placement_answer: read_placement_answer(facts),
    }
}

// ---------------------------------------------------------------------------
// One flavor's row
// ---------------------------------------------------------------------------

/// Where a flavor's count came from (`OpenStackFlavorFitSource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FlavorFitSource {
    /// What Placement answered the probe.
    Placement,
    /// What the hosts' inventories add up to.
    Inventories,
}

/// One flavor as the page lists it (`OpenStackCapacityFlavorRow`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CapacityFlavorRow {
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// Its region.
    pub region_name: Option<String>,
    /// What it asks for.
    #[serde(serialize_with = "serialize_number_record")]
    pub resources: JsRecord<f64>,
    /// Whether it asks for traits too.
    pub has_required_traits: bool,
    /// Whether anyone can ask for it.
    pub is_public: Option<bool>,
    /// The instances that run it.
    #[serde(serialize_with = "serialize_number")]
    pub instance_count: f64,
    /// Room for this many more, host by host, from whichever `source` says.
    #[serde(serialize_with = "serialize_number")]
    pub fits: f64,
    /// Placement answered with as many as it was asked for, so `fits` is a floor.
    pub is_at_least: bool,
    /// Where `fits` came from.
    pub source: FlavorFitSource,
    /// When Placement was asked.
    pub asked_at: Option<String>,
    /// The hosts with room.
    #[serde(serialize_with = "serialize_number")]
    pub hosts_with_room: f64,
    /// As if everything free were on one host.
    #[serde(serialize_with = "serialize_number")]
    pub fits_if_one_pool: f64,
    /// No host could hold one, even empty.
    pub is_too_large_for_every_host: bool,
    /// None fit, and a host someone disabled has room: planned work, not a shortage.
    pub is_only_on_disabled_hosts: bool,
    /// The class that stops it, when none fit.
    pub limited_by: Option<String>,
    /// By zone.
    pub by_zone: Value,
    /// By aggregate.
    pub by_aggregate: Value,
}

/// `isAnswerTrusted`.
fn is_answer_trusted(answer: &PlacementAnswer, now: DateTime<Utc>) -> bool {
    date_parse(&answer.asked_at).is_some_and(|asked_at| {
        now.timestamp_millis() - asked_at <= PLACEMENT_ANSWER_TRUSTED_MINUTES * 60_000
    })
}

/// A JavaScript object of numbers, as JSON.
fn record_value(record: &JsRecord<f64>) -> Value {
    Value::Object(
        record
            .entries()
            .into_iter()
            .map(|(key, value)| (key.to_string(), ou_kubernetes::js::number_value(*value)))
            .collect(),
    )
}

/// `getOpenStackCapacityFlavorRow`: one flavor's row, from its region's `hosts` and the bare
/// metal nodes of its region, which take only a flavor that asks for their class.
pub fn capacity_flavor_row(
    flavor: &CapacityFlavor,
    hosts: &[&CapacityHost],
    bare_metal_providers: &[&CapacityHost],
    now: DateTime<Utc>,
) -> CapacityFlavorRow {
    let resources = &flavor.request.resources;
    let nodes_it_can_ask_for: Vec<&CapacityHost> = bare_metal_providers
        .iter()
        .copied()
        .filter(|provider| {
            resources
                .entries()
                .into_iter()
                .any(|(resource_class, amount)| {
                    *amount > 0.0 && provider.inventories.contains_key(resource_class)
                })
        })
        .collect();
    let candidates: Vec<&CapacityHost> = hosts
        .iter()
        .copied()
        .chain(nodes_it_can_ask_for.iter().copied())
        .collect();
    let fit = flavor_fit(resources, &candidates);
    let answer = flavor
        .placement_answer
        .as_ref()
        .filter(|answer| is_answer_trusted(answer, now));
    let fits = answer.map_or(fit.fits, |answer| answer.fits);

    CapacityFlavorRow {
        id: flavor.id.clone(),
        name: flavor.name.clone(),
        region_name: flavor.region_name.clone(),
        resources: resources.clone(),
        has_required_traits: !flavor.request.required_traits.is_empty()
            || !flavor.request.forbidden_traits.is_empty(),
        is_public: flavor.is_public,
        instance_count: flavor.instance_count,
        fits,
        is_at_least: answer.is_some_and(|answer| answer.is_capped),
        source: if answer.is_some() {
            FlavorFitSource::Placement
        } else {
            FlavorFitSource::Inventories
        },
        asked_at: answer
            .map(|answer| answer.asked_at.clone())
            .filter(|asked_at| !asked_at.is_empty()),
        hosts_with_room: answer.map_or(fit.hosts_with_room, |answer| answer.hosts_with_room),
        fits_if_one_pool: fit.fits_if_one_pool,
        // An answer that found room outranks a sum that found none, and what asks for a class
        // of nodes isn't too large for anything.
        is_too_large_for_every_host: nodes_it_can_ask_for.is_empty()
            && !fit.fits_on_an_empty_host
            && fits == 0.0,
        is_only_on_disabled_hosts: fits == 0.0 && fit.fits_on_disabled_hosts > 0.0,
        limited_by: if fits > 0.0 {
            None
        } else {
            fit.limited_by.clone()
        },
        by_zone: answer.map_or_else(
            || record_value(&fit.by_zone),
            |answer| answer.by_zone.clone(),
        ),
        by_aggregate: answer.map_or_else(
            || record_value(&fit.by_aggregate),
            |answer| answer.by_aggregate.clone(),
        ),
    }
}

/// `isOpenStackFlavorOffered`: public, or a private one someone runs.
pub fn is_flavor_offered(flavor: &CapacityFlavorRow) -> bool {
    flavor.is_public != Some(false) || flavor.instance_count > 0.0
}

// ---------------------------------------------------------------------------
// The whole cloud
// ---------------------------------------------------------------------------

/// The sign of a JavaScript comparer's number, a 0 and NaN going on to the next.
fn by_number(difference: f64) -> Ordering {
    if difference > 0.0 {
        Ordering::Greater
    } else if difference < 0.0 {
        Ordering::Less
    } else {
        Ordering::Equal
    }
}

/// `compareFlavors`: what people run first, then what they can ask for, then the rest.
fn compare_flavors(first: &CapacityFlavor, second: &CapacityFlavor) -> Ordering {
    by_number(second.instance_count - first.instance_count)
        .then_with(|| {
            by_number(
                f64::from(u8::from(second.is_public == Some(true)))
                    - f64::from(u8::from(first.is_public == Some(true))),
            )
        })
        .then_with(|| {
            locale_compare_default(
                first.region_name.as_deref().unwrap_or(""),
                second.region_name.as_deref().unwrap_or(""),
            )
        })
        .then_with(|| locale_compare_numeric(&first.name, &second.name))
}

/// `regionKey`.
fn region_key(region_name: Option<&str>) -> &str {
    region_name.unwrap_or("")
}

/// `compareRollups`.
fn compare_rollups(first: &CapacityRollup, second: &CapacityRollup) -> Ordering {
    locale_compare_default(
        first.region_name.as_deref().unwrap_or(""),
        second.region_name.as_deref().unwrap_or(""),
    )
    .then_with(|| locale_compare_numeric(&first.name, &second.name))
}

/// What Placement holds of one resource class of bare metal nodes in one region
/// (`OpenStackBareMetalCapacityRow`): each counts nodes.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BareMetalCapacityRow {
    /// The region.
    pub region_name: Option<String>,
    /// The class, as Placement names it.
    pub resource_class: String,
    /// The nodes.
    #[serde(serialize_with = "serialize_number")]
    pub node_count: f64,
    /// Of them, those free.
    #[serde(serialize_with = "serialize_number")]
    pub free: f64,
    /// Those used.
    #[serde(serialize_with = "serialize_number")]
    pub used: f64,
    /// Those neither free nor used: Nova's Ironic driver reserves a node it can't use now.
    #[serde(serialize_with = "serialize_number")]
    pub held_back: f64,
}

/// `getOpenStackBareMetalCapacityRows`.
pub fn bare_metal_capacity_rows(providers: &[CapacityHost]) -> Vec<BareMetalCapacityRow> {
    let mut rows: OrderedMap<BareMetalCapacityRow> = OrderedMap::default();
    for provider in providers {
        for (resource_class, inventory) in &provider.inventories {
            let key = format!(
                "{}/{resource_class}",
                region_key(provider.region_name.as_deref())
            );
            let row = rows.entry_or(&key, || BareMetalCapacityRow {
                region_name: provider.region_name.clone(),
                resource_class: resource_class.clone(),
                node_count: 0.0,
                free: 0.0,
                used: 0.0,
                held_back: 0.0,
            });
            let free = inventory_free(inventory);
            row.node_count += inventory.total;
            row.free += free;
            row.used += inventory.used;
            row.held_back += js_max(0.0, inventory.total - free - inventory.used);
        }
    }
    let mut rows = rows.into_values();
    rows.sort_by(|first, second| {
        locale_compare_default(
            first.region_name.as_deref().unwrap_or(""),
            second.region_name.as_deref().unwrap_or(""),
        )
        .then_with(|| by_number(second.node_count - first.node_count))
        .then_with(|| locale_compare_default(&first.resource_class, &second.resource_class))
    });
    rows.truncate(BARE_METAL_CLASS_LIMIT);
    rows
}

/// What kind of thing fills up with no resource class of its own
/// (`OpenStackCapacityPoolKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CapacityPoolKind {
    /// An external network's IPv4 addresses.
    ExternalIpPool,
    /// A storage pool's bytes.
    StoragePool,
}

/// An external network's addresses or a storage pool's bytes (`OpenStackCapacityPool`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CapacityPool {
    /// Which.
    pub kind: CapacityPoolKind,
    /// The network's id or the pool's name: what its page is found by.
    pub id: String,
    /// Its name.
    pub name: String,
    /// Its region.
    pub region_name: Option<String>,
    /// What is used.
    #[serde(serialize_with = "serialize_number")]
    pub used: f64,
    /// What there is.
    #[serde(serialize_with = "serialize_number")]
    pub capacity: f64,
    /// `used` of `capacity`, in percent.
    #[serde(serialize_with = "serialize_optional_number")]
    pub percent: Option<f64>,
}

/// A zone's rollup with whether it can lose a host and what its hosts really use
/// (`OpenStackCapacityZone`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CapacityZone {
    /// Its rollup.
    #[serde(flatten)]
    pub rollup: CapacityRollup,
    /// Whether it can lose its largest host.
    pub headroom: HostFailureHeadroom,
    /// Allocation beside what its hosts really use.
    pub overcommit: Vec<OvercommitReading>,
}

/// What a forecast row is of (`OpenStackCapacityForecastScope`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ForecastScope {
    /// A zone's resource class.
    Zone,
    /// An external network's addresses.
    ExternalIpPool,
    /// A storage pool's bytes.
    StoragePool,
}

impl From<CapacityPoolKind> for ForecastScope {
    fn from(kind: CapacityPoolKind) -> Self {
        match kind {
            CapacityPoolKind::ExternalIpPool => Self::ExternalIpPool,
            CapacityPoolKind::StoragePool => Self::StoragePool,
        }
    }
}

impl ForecastScope {
    /// As the series' label and the snapshot write it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Zone => "zone",
            Self::ExternalIpPool => "external-ip-pool",
            Self::StoragePool => "storage-pool",
        }
    }
}

/// When one thing fills up (`OpenStackCapacityForecastRow`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CapacityForecastRow {
    /// What it is of.
    pub scope: ForecastScope,
    /// A zone's name, a network's or a pool's.
    pub name: String,
    /// A network's id or a pool's name, where the row has a page; "" for a zone.
    pub id: String,
    /// Its region.
    pub region_name: Option<String>,
    /// The class.
    pub resource_class: String,
    /// When.
    pub forecast: Forecast,
}

/// An allocation that has gone on disagreeing (`OpenStackCapacityMismatchRow`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CapacityMismatchRow {
    /// What disagrees.
    #[serde(flatten)]
    pub mismatch: HostAllocationMismatch,
    /// When this was first seen to disagree.
    pub since: String,
}

/// A host whose capacity is not counted (`OpenStackCapacityHostNotCounted`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CapacityHostNotCounted {
    /// Its name.
    pub name: String,
    /// Its region.
    pub region_name: Option<String>,
    /// Its zone.
    pub zone: Option<String>,
    /// Lost or disabled.
    pub state: HostState,
    /// The instances on it.
    #[serde(serialize_with = "serialize_number")]
    pub instance_count: f64,
}

/// What the Capacity page reads, all of it (`OpenStackCapacitySnapshot`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CapacitySnapshot {
    /// When it was worked out.
    pub generated_at: String,
    /// The whole cloud.
    pub cloud: CapacityRollup,
    /// Each region.
    pub regions: Vec<CapacityRollup>,
    /// Each zone.
    pub zones: Vec<CapacityZone>,
    /// Each aggregate, at most [`AGGREGATE_LIMIT`].
    pub aggregates: Vec<CapacityRollup>,
    /// Those left out.
    pub aggregates_left_out: usize,
    /// Each flavor, at most [`FLAVOR_LIMIT`].
    pub flavors: Vec<CapacityFlavorRow>,
    /// Those left out.
    pub flavors_left_out: usize,
    /// External networks and storage pools.
    pub pools: Vec<CapacityPool>,
    /// When things fill up.
    pub forecasts: Vec<CapacityForecastRow>,
    /// When those were read.
    pub forecasts_read_at: Option<String>,
    /// Allocations that have gone on disagreeing.
    pub mismatches: Vec<CapacityMismatchRow>,
    /// When those were checked.
    pub mismatches_checked_at: Option<String>,
    /// Hosts not counted, at most [`HOST_LIST_LIMIT`].
    pub hosts_not_counted: Vec<CapacityHostNotCounted>,
    /// Those left out.
    pub hosts_not_counted_left_out: usize,
    /// Bare metal, by class.
    pub bare_metal_classes: Vec<BareMetalCapacityRow>,
}

/// What a zone's hosts really use, for [`SnapshotInputs::overcommit_of`].
pub type OvercommitOf<'a> = &'a dyn Fn(&[&CapacityHost]) -> Vec<OvercommitReading>;

/// What [`build_capacity_snapshot`] works a snapshot out of.
pub struct SnapshotInputs<'a> {
    /// The hypervisors.
    pub hosts: &'a [CapacityHost],
    /// Placement's bare metal nodes, which are no part of any host, zone or aggregate's sums.
    pub bare_metal_providers: &'a [CapacityHost],
    /// The flavors.
    pub flavors: &'a [CapacityFlavor],
    /// External networks and storage pools.
    pub pools: &'a [CapacityPool],
    /// The forecasts, worked out on their own.
    pub forecasts: Vec<CapacityForecastRow>,
    /// When those were read.
    pub forecasts_read_at: Option<String>,
    /// Allocations that have gone on disagreeing, worked out on their own.
    pub mismatches: Vec<CapacityMismatchRow>,
    /// When those were checked.
    pub mismatches_checked_at: Option<String>,
    /// What a zone's hosts really use, where anything says.
    pub overcommit_of: Option<OvercommitOf<'a>>,
    /// Now.
    pub now: DateTime<Utc>,
}

impl std::fmt::Debug for SnapshotInputs<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SnapshotInputs")
            .field("hosts", &self.hosts.len())
            .field("flavors", &self.flavors.len())
            .field("now", &self.now)
            .finish_non_exhaustive()
    }
}

/// Hosts grouped under a name in a region.
struct HostGroup<'a> {
    region_name: Option<String>,
    name: String,
    hosts: Vec<&'a CapacityHost>,
}

/// Adds `host` to the group of its region named `name`.
fn add_to_group<'a>(groups: &mut OrderedMap<HostGroup<'a>>, name: &str, host: &'a CapacityHost) {
    let key = format!("{}/{name}", region_key(host.region_name.as_deref()));
    let group = groups.entry_or(&key, || HostGroup {
        region_name: host.region_name.clone(),
        name: name.to_string(),
        hosts: Vec::new(),
    });
    group.hosts.push(host);
}

/// `buildOpenStackCapacitySnapshot`.
pub fn build_capacity_snapshot(inputs: SnapshotInputs<'_>) -> CapacitySnapshot {
    let mut hosts_by_region: OrderedMap<Vec<&CapacityHost>> = OrderedMap::default();
    let mut by_group: OrderedMap<HostGroup<'_>> = OrderedMap::default();
    let mut by_aggregate: OrderedMap<HostGroup<'_>> = OrderedMap::default();
    let mut hosts_not_counted: Vec<CapacityHostNotCounted> = Vec::new();

    for host in inputs.hosts {
        hosts_by_region
            .entry_or(region_key(host.region_name.as_deref()), Vec::new)
            .push(host);
        add_to_group(&mut by_group, zone_key(host.zone.as_deref()), host);
        for aggregate in &host.aggregates {
            add_to_group(&mut by_aggregate, aggregate, host);
        }
        if host.state != HostState::Up {
            hosts_not_counted.push(CapacityHostNotCounted {
                name: host.name.clone(),
                region_name: host.region_name.clone(),
                zone: host.zone.clone(),
                state: host.state,
                instance_count: host.instance_count,
            });
        }
    }

    let mut aggregates: Vec<CapacityRollup> = by_aggregate
        .into_values()
        .into_iter()
        .map(|group| {
            capacity_rollup(
                CapacityScope::Aggregate,
                &group.name,
                group.region_name.as_deref(),
                &group.hosts,
            )
        })
        .collect();
    aggregates.sort_by(compare_rollups);
    let aggregates_left_out = aggregates.len().saturating_sub(AGGREGATE_LIMIT);
    aggregates.truncate(AGGREGATE_LIMIT);

    let mut flavors: Vec<&CapacityFlavor> = inputs
        .flavors
        .iter()
        .filter(|flavor| !flavor.is_disabled && !flavor.request.resources.is_empty())
        .collect();
    flavors.sort_by(|first, second| compare_flavors(first, second));
    let flavors_left_out = flavors.len().saturating_sub(FLAVOR_LIMIT);
    flavors.truncate(FLAVOR_LIMIT);

    let all_hosts: Vec<&CapacityHost> = inputs.hosts.iter().collect();
    let cloud = capacity_rollup(CapacityScope::Cloud, "", None, &all_hosts);

    let mut regions: Vec<CapacityRollup> = hosts_by_region
        .clone()
        .into_entries()
        .into_iter()
        .map(|(key, hosts)| {
            let region_name = hosts.first().and_then(|host| host.region_name.as_deref());
            capacity_rollup(CapacityScope::Region, &key, region_name, &hosts)
        })
        .collect();
    regions.sort_by(compare_rollups);

    let mut zones: Vec<CapacityZone> = by_group
        .into_values()
        .into_iter()
        .map(|group| CapacityZone {
            rollup: capacity_rollup(
                CapacityScope::Zone,
                &group.name,
                group.region_name.as_deref(),
                &group.hosts,
            ),
            headroom: host_failure_headroom(&group.hosts),
            overcommit: inputs
                .overcommit_of
                .map(|overcommit_of| overcommit_of(&group.hosts))
                .unwrap_or_default(),
        })
        .collect();
    zones.sort_by(|first, second| compare_rollups(&first.rollup, &second.rollup));

    let flavor_rows: Vec<CapacityFlavorRow> = flavors
        .iter()
        .map(|flavor| {
            let region = region_key(flavor.region_name.as_deref());
            let hosts: Vec<&CapacityHost> =
                hosts_by_region.get(region).cloned().unwrap_or_default();
            let providers: Vec<&CapacityHost> = inputs
                .bare_metal_providers
                .iter()
                .filter(|provider| region_key(provider.region_name.as_deref()) == region)
                .collect();
            capacity_flavor_row(flavor, &hosts, &providers, inputs.now)
        })
        .collect();

    let hosts_not_counted_left_out = hosts_not_counted.len().saturating_sub(HOST_LIST_LIMIT);
    hosts_not_counted.truncate(HOST_LIST_LIMIT);

    CapacitySnapshot {
        generated_at: iso(inputs.now),
        cloud,
        regions,
        zones,
        aggregates,
        aggregates_left_out,
        flavors: flavor_rows,
        flavors_left_out,
        pools: inputs.pools.to_vec(),
        forecasts: inputs.forecasts,
        forecasts_read_at: inputs.forecasts_read_at,
        mismatches: inputs.mismatches,
        mismatches_checked_at: inputs.mismatches_checked_at,
        hosts_not_counted,
        hosts_not_counted_left_out,
        bare_metal_classes: bare_metal_capacity_rows(inputs.bare_metal_providers),
    }
}

/// `readOpenStackCapacityStoragePool`: a storage pool, from its row.
pub fn read_capacity_storage_pool(row: &ResourceRow) -> Option<CapacityPool> {
    let capacity = to_number_or_null(row.disk_capacity_bytes.as_ref())?;
    let used = to_number_or_null(row.disk_allocated_bytes.as_ref())?;
    let name = non_empty(row.name.as_deref())?;
    if capacity <= 0.0 {
        return None;
    }
    Some(CapacityPool {
        kind: CapacityPoolKind::StoragePool,
        id: name.to_string(),
        name: name.to_string(),
        region_name: non_empty(row.region_name.as_deref()).map(str::to_string),
        used,
        capacity,
        percent: percent_of(Some(used), Some(capacity)),
    })
}

/// `readOpenStackCapacityExternalNetwork`: an external network's IPv4 addresses, from its row.
/// Only an external one: a tenant's network filling up is theirs to see.
pub fn read_capacity_external_network(row: &ResourceRow) -> Option<CapacityPool> {
    let facts = row.facts();
    let fact = |name: &str| facts.and_then(|facts| facts.get(name));
    let used = to_number_or_null(fact("ipsUsed"))?;
    let capacity = to_number_or_null(fact("ipsTotal"))?;
    let external_id = non_empty(row.external_id.as_deref())?;
    if fact("isExternal") != Some(&Value::Bool(true)) || capacity <= 0.0 {
        return None;
    }
    Some(CapacityPool {
        kind: CapacityPoolKind::ExternalIpPool,
        id: external_id.to_string(),
        name: non_empty(row.name.as_deref())
            .unwrap_or(external_id)
            .to_string(),
        region_name: non_empty(row.region_name.as_deref()).map(str::to_string),
        used,
        capacity,
        percent: percent_of(Some(used), Some(capacity)),
    })
}

// ---------------------------------------------------------------------------
// Allocations that disagree for long enough to be a finding
// ---------------------------------------------------------------------------

/// `carryOpenStackAllocationMismatches`: a host that went on disagreeing keeps the time it was
/// first seen, and one that stopped is forgotten.
pub fn carry_allocation_mismatches(
    found: Vec<HostAllocationMismatch>,
    previous: &[CapacityMismatchRow],
    now: DateTime<Utc>,
) -> Vec<CapacityMismatchRow> {
    let key_of = |row: &HostAllocationMismatch| {
        format!(
            "{}/{}",
            row.region_name.as_deref().unwrap_or(""),
            row.hypervisor_name
        )
    };
    let mut since: HashMap<String, String> = HashMap::new();
    for row in previous {
        // `new Map(entries)`: the last of a key wins.
        since.insert(key_of(&row.mismatch), row.since.clone());
    }
    let mut rows: Vec<CapacityMismatchRow> = found
        .into_iter()
        .map(|mismatch| {
            let since = since
                .get(&key_of(&mismatch))
                .filter(|since| !since.is_empty())
                .cloned()
                .unwrap_or_else(|| iso(now));
            CapacityMismatchRow { mismatch, since }
        })
        .collect();
    rows.sort_by(|first, second| {
        by_number(
            js_max(second.mismatch.vcpu_excess, 0.0) - js_max(first.mismatch.vcpu_excess, 0.0),
        )
        .then_with(|| {
            by_number(
                js_max(second.mismatch.memory_mb_excess, 0.0)
                    - js_max(first.mismatch.memory_mb_excess, 0.0),
            )
        })
        .then_with(|| {
            locale_compare_default(
                &first.mismatch.hypervisor_name,
                &second.mismatch.hypervisor_name,
            )
        })
    });
    rows.truncate(MISMATCH_LIMIT);
    rows
}

/// The flavors' resources, keyed `<region>/<flavor id>`, as
/// [`allocation_mismatches`] reads them.
pub fn flavor_resources_by_key(flavors: &[CapacityFlavor]) -> HashMap<String, JsRecord<f64>> {
    flavors
        .iter()
        .map(|flavor| {
            (
                format!(
                    "{}/{}",
                    region_key(flavor.region_name.as_deref()),
                    flavor.id
                ),
                flavor.request.resources.clone(),
            )
        })
        .collect()
}

/// [`allocation_mismatches`] of a cloud's hosts, carried from `previous`.
pub fn current_mismatches(
    hosts: &[CapacityHost],
    flavors: &[CapacityFlavor],
    instances: &[InstancesOnHost],
    previous: &[CapacityMismatchRow],
    now: DateTime<Utc>,
) -> Vec<CapacityMismatchRow> {
    let found = allocation_mismatches(hosts, instances, &flavor_resources_by_key(flavors));
    carry_allocation_mismatches(found, previous, now)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use serde_json::json;

    fn row(value: Value) -> ResourceRow {
        serde_json::from_value(value).unwrap_or_default()
    }

    #[test]
    fn a_flavor_s_id_drops_its_region() {
        let flavor = read_capacity_flavor(
            &row(json!({
                "externalId": "RegionOne/42", "regionName": "RegionOne", "name": "",
                "vcpuCapacity": 2, "memoryCapacityBytes": 2_147_483_648_u64,
                "diskCapacityBytes": 21_474_836_480_u64, "facts": { "isPublic": false }
            })),
            3.0,
        );
        assert_eq!(flavor.id, "42");
        assert_eq!(flavor.name, "42");
        assert_eq!(flavor.is_public, Some(false));
        assert_eq!(
            flavor.request.resources.entries(),
            vec![("VCPU", &2.0), ("MEMORY_MB", &2048.0), ("DISK_GB", &20.0)]
        );
    }

    #[test]
    fn a_placement_answer_is_trusted_for_six_hours() {
        let now = Utc
            .with_ymd_and_hms(2026, 12, 18, 12, 0, 0)
            .single()
            .unwrap_or_default();
        let answer = PlacementAnswer {
            asked_at: "2026-12-18T06:00:00.000Z".to_string(),
            fits: 3.0,
            hosts_with_room: 1.0,
            is_capped: false,
            by_zone: json!({}),
            by_aggregate: json!({}),
        };
        assert!(is_answer_trusted(&answer, now));
        let older = PlacementAnswer {
            asked_at: "2026-12-18T05:59:59.999Z".to_string(),
            ..answer
        };
        assert!(!is_answer_trusted(&older, now));
    }

    #[test]
    fn only_an_external_network_is_a_pool() {
        let network = |is_external: bool| {
            row(json!({
                "externalId": "net-1", "facts": { "isExternal": is_external, "ipsUsed": 5, "ipsTotal": 20 }
            }))
        };
        let pool = read_capacity_external_network(&network(true));
        assert_eq!(pool.as_ref().map(|pool| pool.percent), Some(Some(25.0)));
        assert_eq!(pool.map(|pool| pool.name), Some("net-1".to_string()));
        assert!(read_capacity_external_network(&network(false)).is_none());
    }
}
