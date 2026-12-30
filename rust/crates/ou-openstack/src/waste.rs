//! WHAT COULD BE RECLAIMED (Node's `Common/Types/OpenStack/OpenStackWaste.ts`, and the part of
//! `OpenStackUsageRefresh.readWaste` that works on what it read).
//!
//! Six rules, each a recommendation with what it would free. Nothing here does anything: a person
//! reads the list on the Spend page, runs the command it gives and decides. So each rule's first
//! duty is never to name something in use, and whatever a rule can't be sure of isn't named. A
//! row with no date is never old, a row that doesn't say whether it's attached isn't unattached,
//! and a cloud that can't say which image an instance booted from has no unused images as far as
//! anyone here can tell, and the page says that instead.
//!
//! How long something has been so comes from the cloud's own clock where it reports one (a probe
//! does), because a cloud connected today may have held that volume for a year. Otherwise it's
//! how long OneUptime has seen it so, which can only ever say too little.

use crate::capacity::{
    compare_f64_asc, compare_f64_desc, fit_on_host, host_failure_headroom, inventory_capacity,
    js_max, or_zero, CapacityHost, HostFailureState, HostState, InstancesOnHost, Inventory,
    OrderedMap, HOST_FAILURE_RESOURCE_CLASSES, RESOURCE_DISK_GB, RESOURCE_MEMORY_MB, RESOURCE_VCPU,
};
use crate::capacity_refresh::CapacityRows;
use crate::capacity_snapshot::{read_capacity_flavor, read_capacity_host};
use crate::health_rules::short_host_name;
use crate::js::{is_truthy, iso_of_time};
use crate::price_list::{usage_cost, PriceList};
use crate::usage::{
    add_usage, flavor_usage_key, FlavorHolding, ProjectHolding, UsageQuantities, UsageRows,
    HOURS_IN_A_MONTH, INSTANCE_STATUS_SHUT_OFF,
};
use chrono::{DateTime, Utc};
use ou_kubernetes::js::to_js_string;
use ou_kubernetes::js_builtins::{
    date_parse, locale_compare_default, math_round, serialize_number, serialize_optional_number,
    sort_code_units, value_to_number, JsRecord,
};
use serde::Serialize;
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};

/// A rule (`OpenStackWasteRuleId`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum WasteRule {
    /// Volumes attached to nothing.
    UnattachedVolume,
    /// Floating IPs nothing is using.
    SpareFloatingIp,
    /// Instances shut off for a long time.
    ShutOffInstance,
    /// Images nothing was booted from.
    UnusedImage,
    /// Old volume snapshots.
    OldSnapshot,
    /// Hypervisors that could be emptied.
    MovableHost,
}

/// Why a rule can't be run on a cloud, and so has found nothing (`OpenStackWasteCannotTell`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum WasteCannotTell {
    /// The agent's series don't say which image an instance booted from.
    ImagesInUseNotReported,
    /// The agent's exporter has no series per snapshot.
    SnapshotsNotReported,
}

/// How long a volume is available, attached to nothing, before it's named
/// (`OPENSTACK_WASTE_VOLUME_DAYS`).
pub const WASTE_VOLUME_DAYS: f64 = 30.0;
/// How long a floating IP is unassociated (`OPENSTACK_WASTE_FLOATING_IP_DAYS`).
pub const WASTE_FLOATING_IP_DAYS: f64 = 7.0;
/// How long an instance is shut off (`OPENSTACK_WASTE_INSTANCE_DAYS`).
pub const WASTE_INSTANCE_DAYS: f64 = 30.0;
/// How old an image is: a younger one was probably uploaded to be used, and just hasn't been yet
/// (`OPENSTACK_WASTE_IMAGE_DAYS`).
pub const WASTE_IMAGE_DAYS: f64 = 30.0;
/// How old a snapshot is (`OPENSTACK_WASTE_SNAPSHOT_DAYS`).
pub const WASTE_SNAPSHOT_DAYS: f64 = 90.0;
/// A host this little of whose vCPUs and memory is promised, in percent of what Placement offers
/// (`OPENSTACK_WASTE_IDLE_HOST_ALLOCATED_PERCENT`): allocated rather than busy, because that's
/// what moving its instances has to find room for.
pub const WASTE_IDLE_HOST_ALLOCATED_PERCENT: f64 = 20.0;
/// How many rows a rule reads, oldest first (`OPENSTACK_WASTE_ROWS_READ`).
pub const WASTE_ROWS_READ: usize = 5000;
/// How many of those a page lists by name (`OPENSTACK_WASTE_ITEMS_KEPT`).
pub const WASTE_ITEMS_KEPT: usize = 50;
/// How often the rules run, in minutes (`OPENSTACK_WASTE_EVERY_MINUTES`): what they find moves
/// in days, and a run reads several lists.
pub const WASTE_EVERY_MINUTES: i64 = 60;

const MS_IN_A_DAY: f64 = 24.0 * 60.0 * 60.0 * 1000.0;
const BYTES_IN_A_GB: f64 = 1024.0 * 1024.0 * 1024.0;
const BYTES_IN_A_MIB: f64 = 1024.0 * 1024.0;
const MIB_IN_A_GB: f64 = 1024.0;
/// A status first seen when the row was made says nothing of when it began, so what the cloud's
/// own clock says wins. A change seen later than this after the row was made was really seen.
const FIRST_SIGHT_MS: f64 = 10.0 * 60.0 * 1000.0;

/// What a rule reads of a row (`OpenStackWasteRow`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WasteRow {
    /// Its id in the cloud.
    pub external_id: String,
    /// Its name.
    pub name: Option<String>,
    /// Its region.
    pub region_name: Option<String>,
    /// The OpenStack project that holds it.
    pub open_stack_project_id: Option<String>,
    /// Its status.
    pub status: Option<String>,
    /// When OneUptime saw its status change, in milliseconds.
    pub state_changed_at: Option<i64>,
    /// When OneUptime first saw it, in milliseconds.
    pub created_at: Option<i64>,
    /// `Number(diskCapacityBytes)`: its size, `None` when the row has none.
    pub disk_capacity_bytes: Option<f64>,
    /// Everything else it says. Facts that aren't an object say nothing.
    pub facts: Option<Value>,
}

impl WasteRow {
    /// `factsOf(row)`.
    fn facts(&self) -> Option<&Map<String, Value>> {
        self.facts.as_ref().and_then(Value::as_object)
    }

    /// `factsOf(row)[name]`.
    fn fact(&self, name: &str) -> Option<&Value> {
        self.facts().and_then(|facts| facts.get(name))
    }

    /// `name in factsOf(row)`.
    fn says(&self, name: &str) -> bool {
        self.facts().is_some_and(|facts| facts.contains_key(name))
    }

    /// `factsOf(row)[name]`, as JavaScript reads it true.
    fn fact_is_truthy(&self, name: &str) -> bool {
        self.fact(name).is_some_and(is_truthy)
    }

    /// `(factsOf(row)[name] as string | undefined) || null`: the fact as it is, when it reads true.
    fn truthy_fact(&self, name: &str) -> Option<Value> {
        self.fact(name).filter(|value| is_truthy(value)).cloned()
    }
}

/// What the rows say a rule could free (`OpenStackWasteFrees`).
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WasteFrees {
    /// Storage, in GB.
    #[serde(serialize_with = "serialize_number")]
    pub storage_gb: f64,
    /// Floating IPs.
    #[serde(serialize_with = "serialize_number")]
    pub floating_ips: f64,
    /// vCPUs.
    #[serde(serialize_with = "serialize_number")]
    pub vcpus: f64,
    /// Memory, in GB.
    #[serde(serialize_with = "serialize_number")]
    pub memory_gb: f64,
    /// Local disk, in GB.
    #[serde(serialize_with = "serialize_number")]
    pub disk_gb: f64,
    /// Hosts.
    #[serde(serialize_with = "serialize_number")]
    pub hosts: f64,
}

/// `addOpenStackWasteFrees`.
pub fn add_waste_frees(first: &WasteFrees, second: &WasteFrees) -> WasteFrees {
    WasteFrees {
        storage_gb: first.storage_gb + second.storage_gb,
        floating_ips: first.floating_ips + second.floating_ips,
        vcpus: first.vcpus + second.vcpus,
        memory_gb: first.memory_gb + second.memory_gb,
        disk_gb: first.disk_gb + second.disk_gb,
        hosts: first.hosts + second.hosts,
    }
}

/// One thing a rule names (`OpenStackWasteItem`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WasteItem {
    /// Its id: a row's id in the cloud, or a host's name.
    pub id: String,
    /// Its name.
    pub name: Option<String>,
    /// Its region.
    pub region_name: Option<String>,
    /// The OpenStack project that holds it.
    pub open_stack_project_id: Option<String>,
    /// When it became so, as far as anyone here can tell.
    pub since: Option<String>,
    /// What it would free.
    pub frees: WasteFrees,
    /// A host's: what it holds now, which is what has to move first.
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "serialize_optional_number"
    )]
    pub instance_count: Option<f64>,
    /// A shut-off instance's flavor, as its row says it; `Some(None)` when it says none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flavor_id: Option<Option<Value>>,
    /// A volume's type, likewise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub volume_type: Option<Option<Value>>,
}

/// What one rule found (`OpenStackWasteFinding`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WasteFinding {
    /// The rule.
    pub rule: WasteRule,
    /// Set when the rule can't be run on this cloud, and then it has found nothing.
    pub cannot_tell: Option<WasteCannotTell>,
    /// How many it found.
    pub count: usize,
    /// The rule read as many rows as it reads, so there are more than this.
    pub is_partial: bool,
    /// What they would free, together.
    pub frees: WasteFrees,
    /// What they come to a month at today's prices, where a price is set.
    #[serde(serialize_with = "serialize_optional_number")]
    pub monthly_amount: Option<f64>,
    /// The first of them, by name.
    pub items: Vec<WasteItem>,
}

/// `toTime` of a fact: `new Date(value).getTime()`; no time for no value, `null`, `""`, and
/// whatever JavaScript reads as no date. A number is a time already; a list reads as the text it
/// joins to, and an object as none.
pub(crate) fn fact_time(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Null => None,
        Value::String(text) if text.is_empty() => None,
        Value::String(text) => date_parse(text).map(|time| time as f64),
        Value::Number(number) => number
            .as_f64()
            // TimeClip: a time is a whole number of milliseconds within 8.64e15 of 1970.
            .filter(|time| time.is_finite() && time.abs() <= 8.64e15)
            .map(|time| time.trunc() + 0.0),
        Value::Bool(flag) => Some(if *flag { 1.0 } else { 0.0 }),
        list @ Value::Array(_) => date_parse(&to_js_string(list)).map(|time| time as f64),
        Value::Object(_) => None,
    }
}

/// `gbOf`: a row's size in GB, nothing when it says none.
fn gb_of(row: &WasteRow) -> f64 {
    row.disk_capacity_bytes
        .filter(|bytes| bytes.is_finite() && *bytes > 0.0)
        .map_or(0.0, |bytes| bytes / BYTES_IN_A_GB)
}

/// `getOpenStackWasteSince`: since when a row has been in the state it's in, in milliseconds.
/// The cloud's `updated_at` moves on any change to the part, so nothing can have happened to it
/// since; it only moves too often, which says too little rather than too much. A status
/// OneUptime really saw change is later evidence than a cloud clock that has stopped being
/// reported (a cloud moved from a probe to an agent keeps the old one).
pub fn waste_since(row: &WasteRow) -> Option<f64> {
    let state_changed_at = row.state_changed_at.map(|time| time as f64);
    let first_seen_at = row.created_at.map(|time| time as f64);
    let Some(updated_at) = fact_time(row.fact("updatedAt")) else {
        return state_changed_at.or(first_seen_at);
    };
    if let (Some(changed), Some(first)) = (state_changed_at, first_seen_at) {
        if changed - first > FIRST_SIGHT_MS {
            return Some(js_max(changed, updated_at));
        }
    }
    Some(updated_at)
}

/// `isOlderThan`: whether `since` is at least `days` before `now`, and not after it.
fn is_older_than(since: Option<f64>, now: DateTime<Utc>, days: f64) -> bool {
    let now = now.timestamp_millis() as f64;
    since.is_some_and(|since| since <= now && now - since >= days * MS_IN_A_DAY)
}

/// `OPENSTACK_IMAGE_VOLUME_NAME` (`/^image-<uuid>$/i`): the volumes Cinder keeps for an image,
/// its image-volume cache and what's behind an image on Glance's Cinder store. Each sits
/// available and attached to nothing for as long as it's doing its job.
fn is_image_volume_name(name: &str) -> bool {
    let Some(id) = name
        .get(..6)
        .filter(|prefix| prefix.eq_ignore_ascii_case("image-"))
        .and_then(|_| name.get(6..))
    else {
        return false;
    };
    let groups: Vec<&str> = id.split('-').collect();
    groups.len() == 5
        && groups.iter().zip([8, 4, 4, 4, 12]).all(|(group, length)| {
            group.len() == length && group.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
}

/// `isOpenStackVolumeWaste`: exactly `available` (attaching, detaching, backing up, in error or
/// in use all say someone's at it), saying it's attached to nothing, and so for 30 days.
pub fn is_volume_waste(row: &WasteRow, now: DateTime<Utc>) -> bool {
    row.status.as_deref() == Some("available")
        && row.says("attachedToInstance")
        && !row.fact_is_truthy("attachedToInstance")
        && !is_image_volume_name(row.name.as_deref().unwrap_or(""))
        && is_older_than(waste_since(row), now, WASTE_VOLUME_DAYS)
}

/// `isOpenStackFloatingIpWaste`: Neutron's status alone won't do, since an address on a port
/// whose instance is off is DOWN and still spoken for. In use means it has a router or a port
/// (`isOpenStackFloatingIpAssociated`), and an address reading ACTIVE with neither has lost a
/// label, which isn't the same as not being used.
pub fn is_floating_ip_waste(row: &WasteRow, now: DateTime<Utc>) -> bool {
    row.status.as_deref() != Some("ACTIVE")
        && row.says("routerId")
        && !(row.fact_is_truthy("routerId") || row.fact_is_truthy("portId"))
        && is_older_than(waste_since(row), now, WASTE_FLOATING_IP_DAYS)
}

/// `isOpenStackInstanceWaste`: shut off for 30 days.
pub fn is_instance_waste(row: &WasteRow, now: DateTime<Utc>) -> bool {
    row.status.as_deref() == Some(INSTANCE_STATUS_SHUT_OFF)
        && is_older_than(waste_since(row), now, WASTE_INSTANCE_DAYS)
}

/// `getOpenStackImagesInUse`: what every instance and volume says it came from. `None` when any
/// instance doesn't say, which is the agent's series, and then no image can be called unused.
/// An instance saying nothing is different from one saying none: a probe writes the fact either
/// way, and none is one booted from a volume.
pub fn images_in_use(
    instance_image_ids: &[Option<String>],
    volume_image_ids: &[Option<String>],
    instances_not_saying: f64,
) -> Option<HashSet<String>> {
    if instances_not_saying > 0.0 {
        return None;
    }
    Some(
        instance_image_ids
            .iter()
            .chain(volume_image_ids)
            .flatten()
            .filter(|id| !id.is_empty())
            .cloned()
            .collect(),
    )
}

/// `getOpenStackImageAge`: when Glance says it made the image, else when OneUptime first saw it.
fn image_age(row: &WasteRow) -> Option<f64> {
    let seconds = row
        .fact("createdAtSeconds")
        .map_or(f64::NAN, value_to_number);
    if seconds.is_finite() && seconds > 0.0 {
        Some(seconds * 1000.0)
    } else {
        row.created_at.map(|time| time as f64)
    }
}

/// `isOpenStackImageWaste`: active, private or shared, not protected, 30 days old, and nothing
/// here came from it. Public images are left out: they're what people boot from next.
pub fn is_image_waste(
    row: &WasteRow,
    images_in_use: Option<&HashSet<String>>,
    now: DateTime<Utc>,
) -> bool {
    let Some(images_in_use) = images_in_use else {
        return false;
    };
    let visibility = row.fact("visibility").and_then(Value::as_str);
    row.status.as_deref() == Some("active")
        && matches!(visibility, Some("private" | "shared"))
        && row.fact("isProtected") != Some(&Value::Bool(true))
        && !images_in_use.contains(&row.external_id)
        && is_older_than(image_age(row), now, WASTE_IMAGE_DAYS)
}

/// `getOpenStackSnapshotAge`: when Cinder says it made the snapshot, else when OneUptime first
/// saw it.
fn snapshot_age(row: &WasteRow) -> Option<f64> {
    fact_time(row.fact("createdAt")).or(row.created_at.map(|time| time as f64))
}

/// `isOpenStackSnapshotWaste`: available, and made 90 days ago.
pub fn is_snapshot_waste(row: &WasteRow, now: DateTime<Utc>) -> bool {
    row.status.as_deref() == Some("available")
        && is_older_than(snapshot_age(row), now, WASTE_SNAPSHOT_DAYS)
}

// ---------------------------------------------------------------------------
// Hosts that could be emptied
// ---------------------------------------------------------------------------

/// What a flavor asks of a host, for moving its instances (`OpenStackMovableHostFlavor`).
#[derive(Debug, Clone, PartialEq)]
pub struct MovableHostFlavor {
    /// Its region.
    pub region_name: Option<String>,
    /// Its id in its region.
    pub flavor_id: String,
    /// What it asks Placement for.
    pub resources: JsRecord<f64>,
}

/// `getAllocatedPercent`: what is promised of a class, in percent of what Placement offers; all
/// of it when the host has none.
fn allocated_percent(inventory: Option<&Inventory>) -> f64 {
    let Some(inventory) = inventory else {
        return 100.0;
    };
    let capacity = inventory_capacity(inventory);
    if capacity > 0.0 {
        (inventory.used / capacity) * 100.0
    } else {
        100.0
    }
}

/// `sameAggregates`: the same aggregates, in any order.
fn same_aggregates(first: &[String], second: &[String]) -> bool {
    let joined = |names: &[String]| {
        let mut names = names.to_vec();
        sort_code_units(&mut names);
        names.join("\n")
    };
    first.len() == second.len() && joined(first) == joined(second)
}

/// The order of `a - b || then()`, of JavaScript's comparers: a difference that is no number is
/// none.
/// `placeOnOthers`: each instance, largest first, on the first of `destinations` (positions in
/// `others`) with room for it, what it takes added to that host. False when one finds no room.
fn place_on_others(
    others: &mut [CapacityHost],
    destinations: &[usize],
    instances: &[&JsRecord<f64>],
) -> bool {
    for resources in instances {
        let target = destinations.iter().copied().find(|at| {
            others
                .get(*at)
                .is_some_and(|other| fit_on_host(&other.inventories, resources).fit >= 1.0)
        });
        let Some(target) = target.and_then(|at| others.get_mut(at)) else {
            return false;
        };
        for (resource_class, amount) in resources.entries() {
            if let Some(inventory) = target.inventories.get_mut(resource_class) {
                inventory.used += or_zero(Some(*amount));
            }
        }
    }
    true
}

/// `isEveryAllocationExplained`: whether what Placement says this host has allocated is what its
/// instances' flavors add up to. If it's more, something else is holding room here (an orphaned
/// allocation, a move), and moving these instances wouldn't empty it. Boot-from-volume instances
/// ask less disk than their flavor says, so only the classes a host failure is judged on are held
/// to it, and only for being under.
fn is_every_allocation_explained(host: &CapacityHost, instances: &[&JsRecord<f64>]) -> bool {
    HOST_FAILURE_RESOURCE_CLASSES.iter().all(|resource_class| {
        let Some(inventory) = host.inventories.get(*resource_class) else {
            return true;
        };
        let mut expected = 0.0;
        for resources in instances {
            expected += or_zero(resources.get(resource_class).copied());
        }
        inventory.used <= expected
    })
}

/// `getOpenStackMovableHosts`: which hosts could be emptied together. A host is named only when:
///
/// - it's up, and so is every host in its zone: a zone already short a host, or with one taken
///   out on purpose, is in no state to give up another;
/// - little of it is allocated, and nothing on it is on its way anywhere;
/// - every instance's flavor is known and its allocations add up, so what has to move is known;
/// - those instances, largest first, each find a place on a host in the same zone and the same
///   aggregates, so a flavor split across several hosts' spare room doesn't count as fitting;
/// - the zone can still lose a host with this one gone (the check behind Reserved Headroom Gone).
///
/// Hosts are taken emptiest first, each on what the ones before it left, so what's named can all
/// be done, and what it frees can be added up. Nothing's said of hosts in a zone the rows don't
/// name.
pub fn movable_hosts(
    hosts: &[CapacityHost],
    instances_on_hosts: &[InstancesOnHost],
    flavors: &[MovableHostFlavor],
) -> Vec<WasteItem> {
    let region = |name: Option<&str>| name.unwrap_or("").to_string();
    let mut flavor_resources: HashMap<String, &JsRecord<f64>> = HashMap::new();
    for flavor in flavors {
        flavor_resources.insert(
            format!(
                "{}/{}",
                region(flavor.region_name.as_deref()),
                flavor.flavor_id
            ),
            &flavor.resources,
        );
    }

    // Nova's names for a host differ by who's asked: see `isSameOpenStackHost`.
    let mut instances_by_host: HashMap<String, Vec<&InstancesOnHost>> = HashMap::new();
    for row in instances_on_hosts {
        let key = format!(
            "{}/{}",
            region(row.region_name.as_deref()),
            short_host_name(Some(&row.hypervisor_name))
        );
        instances_by_host.entry(key).or_default().push(row);
    }

    let mut zones: OrderedMap<Vec<CapacityHost>> = OrderedMap::default();
    for host in hosts {
        if let Some(zone) = host.zone.as_deref().filter(|zone| !zone.is_empty()) {
            let key = format!("{}/{zone}", region(host.region_name.as_deref()));
            zones.entry_or(&key, Vec::new).push(host.clone());
        }
    }

    let mut movable = Vec::new();
    for hosts_of_zone in zones.into_values() {
        if hosts_of_zone.iter().any(|host| host.state != HostState::Up) {
            continue;
        }
        let vcpu_percent =
            |host: &CapacityHost| allocated_percent(host.inventories.get(RESOURCE_VCPU));
        let is_idle = |host: &&CapacityHost| {
            vcpu_percent(host) <= WASTE_IDLE_HOST_ALLOCATED_PERCENT
                && allocated_percent(host.inventories.get(RESOURCE_MEMORY_MB))
                    <= WASTE_IDLE_HOST_ALLOCATED_PERCENT
        };
        let mut candidates: Vec<&CapacityHost> = hosts_of_zone.iter().filter(is_idle).collect();
        candidates.sort_by(|first, second| {
            compare_f64_asc(vcpu_percent(first), vcpu_percent(second))
                .then_with(|| locale_compare_default(&first.name, &second.name))
        });

        let mut remaining: Vec<CapacityHost> = hosts_of_zone.clone();
        for candidate in candidates {
            const MAX_MOVABLE_INSTANCES_PER_HOST: usize = 100_000;
            let host_limit = if candidate.instance_count.is_finite()
                && candidate.instance_count >= 0.0
                && candidate.instance_count <= MAX_MOVABLE_INSTANCES_PER_HOST as f64
            {
                candidate.instance_count as usize
            } else {
                continue;
            };
            let rows: &[&InstancesOnHost] = instances_by_host
                .get(&format!(
                    "{}/{}",
                    region(candidate.region_name.as_deref()),
                    short_host_name(Some(&candidate.name))
                ))
                .map_or(&[], Vec::as_slice);
            let is_in_flux = rows.iter().any(|row| row.moving_count > 0.0);
            let mut instances: Vec<&JsRecord<f64>> = Vec::new();
            let mut is_known = true;
            for row in rows {
                let resources = row
                    .flavor_id
                    .as_deref()
                    .filter(|id| !id.is_empty())
                    .and_then(|id| {
                        flavor_resources
                            .get(&format!("{}/{id}", region(row.region_name.as_deref())))
                    });
                // Guard against non-finite or excessive counts that cannot match `candidate.instance_count`
                // and would otherwise loop or exhaust memory.
                let Some(resources) =
                    resources.filter(|_| row.count.is_finite() && row.count <= host_limit as f64)
                else {
                    is_known = false;
                    break;
                };
                let mut index = 0.0;
                while index < row.count {
                    if instances.len() >= host_limit {
                        is_known = false;
                        break;
                    }
                    instances.push(resources);
                    index += 1.0;
                }
                if !is_known {
                    break;
                }
            }

            // The host's own count, from Nova, beside the instances' rows: if they differ,
            // something on this host isn't accounted for, and "nothing else is here" can't be said
            // of it.
            if is_in_flux
                || !is_known
                || instances.len() as f64 != candidate.instance_count
                || !is_every_allocation_explained(candidate, &instances)
            {
                continue;
            }

            let mut others: Vec<CapacityHost> = remaining
                .iter()
                .filter(|host| host.name != candidate.name)
                .cloned()
                .collect();
            let destinations: Vec<usize> = others
                .iter()
                .enumerate()
                .filter(|(_, host)| same_aggregates(&host.aggregates, &candidate.aggregates))
                .map(|(at, _)| at)
                .collect();
            let mut largest_first = instances.clone();
            largest_first.sort_by(|first, second| {
                let of =
                    |resources: &JsRecord<f64>, class: &str| or_zero(resources.get(class).copied());
                compare_f64_desc(
                    of(first, RESOURCE_MEMORY_MB),
                    of(second, RESOURCE_MEMORY_MB),
                )
                .then_with(|| compare_f64_desc(of(first, RESOURCE_VCPU), of(second, RESOURCE_VCPU)))
            });

            if !place_on_others(&mut others, &destinations, &largest_first)
                || host_failure_headroom(&others.iter().collect::<Vec<_>>()).state
                    != HostFailureState::CanLoseAHost
            {
                continue;
            }
            remaining = others;

            let capacity_of = |resource_class: &str| {
                candidate
                    .inventories
                    .get(resource_class)
                    .map_or(0.0, inventory_capacity)
            };
            movable.push(WasteItem {
                id: candidate.name.clone(),
                name: Some(candidate.name.clone()),
                region_name: candidate.region_name.clone(),
                open_stack_project_id: None,
                since: None,
                frees: WasteFrees {
                    hosts: 1.0,
                    vcpus: capacity_of(RESOURCE_VCPU),
                    memory_gb: capacity_of(RESOURCE_MEMORY_MB) / MIB_IN_A_GB,
                    disk_gb: capacity_of(RESOURCE_DISK_GB),
                    ..WasteFrees::default()
                },
                instance_count: Some(candidate.instance_count),
                flavor_id: None,
                volume_type: None,
            });
        }
    }
    movable
}

// ---------------------------------------------------------------------------
// The findings
// ---------------------------------------------------------------------------

/// What a shut-off instance's flavor gives it (`OpenStackWasteFlavor`).
#[derive(Debug, Clone, PartialEq)]
pub struct WasteFlavor {
    /// Its name.
    pub name: Option<String>,
    /// Its vCPUs.
    pub vcpus: f64,
    /// Its memory, in MiB.
    pub ram_mib: f64,
    /// Its local disk, in GB.
    pub disk_gb: f64,
}

/// What a shut-off instance's flavor gives it, by region and flavor id; `None` for one the cloud
/// no longer lists.
pub type FlavorOf<'a> = &'a dyn Fn(Option<&str>, Option<&str>) -> Option<WasteFlavor>;

/// What the rules read (`OpenStackWasteInput`).
pub struct WasteInput<'a> {
    /// Available volumes, oldest first.
    pub volumes: &'a [WasteRow],
    /// Floating IPs.
    pub floating_ips: &'a [WasteRow],
    /// Shut-off instances.
    pub instances: &'a [WasteRow],
    /// Active images.
    pub images: &'a [WasteRow],
    /// Available snapshots.
    pub snapshots: &'a [WasteRow],
    /// What a shut-off instance's flavor gives it.
    pub flavor_of: FlavorOf<'a>,
    /// The images something here came from; `None` when the cloud can't say.
    pub images_in_use: Option<&'a HashSet<String>>,
    /// Whether this cloud reports each snapshot at all: an agent's cloud reports a count.
    pub snapshots_are_reported: bool,
    /// The hosts that could be emptied.
    pub movable_hosts: Vec<WasteItem>,
    /// The cloud's price list.
    pub price_list: Option<&'a PriceList>,
    /// Now.
    pub now: DateTime<Utc>,
}

impl std::fmt::Debug for WasteInput<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WasteInput")
            .field("volumes", &self.volumes.len())
            .field("floating_ips", &self.floating_ips.len())
            .field("instances", &self.instances.len())
            .field("images", &self.images.len())
            .field("snapshots", &self.snapshots.len())
            .field("movable_hosts", &self.movable_hosts.len())
            .field("now", &self.now)
            .finish_non_exhaustive()
    }
}

/// `toOpenStackWasteItem`: what's named by rows comes out the same way whichever rule found it.
fn to_waste_item(
    row: &WasteRow,
    since: Option<f64>,
    frees: WasteFrees,
    flavor_id: Option<Option<Value>>,
    volume_type: Option<Option<Value>>,
) -> WasteItem {
    let text = |value: &Option<String>| value.clone().filter(|text| !text.is_empty());
    WasteItem {
        id: row.external_id.clone(),
        name: text(&row.name),
        region_name: text(&row.region_name),
        open_stack_project_id: text(&row.open_stack_project_id),
        since: since.and_then(iso_of_time),
        frees,
        instance_count: None,
        flavor_id,
        volume_type,
    }
}

/// `toFinding`: what a rule's items add up to, and the first of them by name.
fn to_finding(
    rule: WasteRule,
    items: Vec<WasteItem>,
    rows_read: usize,
    cannot_tell: Option<WasteCannotTell>,
    monthly_amount_of: &dyn Fn(&WasteItem) -> Option<f64>,
) -> WasteFinding {
    let mut frees = WasteFrees::default();
    let mut monthly_amount: Option<f64> = None;
    for item in &items {
        frees = add_waste_frees(&frees, &item.frees);
        if let Some(amount) = monthly_amount_of(item) {
            monthly_amount = Some(or_zero(monthly_amount) + amount);
        }
    }
    WasteFinding {
        rule,
        cannot_tell,
        count: items.len(),
        is_partial: rows_read >= WASTE_ROWS_READ,
        frees,
        monthly_amount: monthly_amount.map(|amount| math_round(amount * 100.0) / 100.0),
        items: items.into_iter().take(WASTE_ITEMS_KEPT).collect(),
    }
}

/// A holding of nothing but what's given, as `getMonthlyAmount` fills one in.
fn holding_of(fill: impl FnOnce(&mut ProjectHolding)) -> ProjectHolding {
    let mut holding = ProjectHolding {
        open_stack_project_id: String::new(),
        flavors: Vec::new(),
        volume_gb_by_type: JsRecord::new(),
        floating_ips: 0.0,
        image_gb: 0.0,
        snapshot_gb: 0.0,
    };
    fill(&mut holding);
    holding
}

/// `getMonthlyAmount`: what holding this for a month comes to, by the same sum as a project's
/// cost. A price of zero is no price, so a rule with none says what it frees and no amount.
fn monthly_amount(holding: &ProjectHolding, price_list: Option<&PriceList>) -> Option<f64> {
    let price_list = price_list?;
    usage_cost(
        &add_usage(&UsageQuantities::default(), holding, HOURS_IN_A_MONTH),
        Some(price_list),
    )
    .amount
}

/// `${value || ""}` of a fact kept as it is.
fn text_of_fact(value: Option<&Value>) -> Option<String> {
    value.map(to_js_string)
}

/// `getOpenStackWasteFindings`: every rule over what was read, in the order a page lists them,
/// the largest thing first.
pub fn waste_findings(input: &WasteInput<'_>) -> Vec<WasteFinding> {
    let now = input.now;

    let volumes: Vec<WasteItem> = input
        .volumes
        .iter()
        .filter(|row| is_volume_waste(row, now))
        .map(|row| {
            to_waste_item(
                row,
                waste_since(row),
                WasteFrees {
                    storage_gb: gb_of(row),
                    ..WasteFrees::default()
                },
                None,
                Some(row.truthy_fact("volumeType")),
            )
        })
        .collect();

    let floating_ips: Vec<WasteItem> = input
        .floating_ips
        .iter()
        .filter(|row| is_floating_ip_waste(row, now))
        .map(|row| {
            to_waste_item(
                row,
                waste_since(row),
                WasteFrees {
                    floating_ips: 1.0,
                    ..WasteFrees::default()
                },
                None,
                None,
            )
        })
        .collect();

    let flavor_of_item = |region_name: Option<&str>, flavor_id: Option<&Value>| {
        (input.flavor_of)(region_name, text_of_fact(flavor_id).as_deref())
    };
    let instances: Vec<WasteItem> = input
        .instances
        .iter()
        .filter(|row| is_instance_waste(row, now))
        .map(|row| {
            let flavor_id = row.truthy_fact("flavorId");
            let region_name = row.region_name.as_deref().filter(|name| !name.is_empty());
            let frees = match flavor_of_item(region_name, flavor_id.as_ref()) {
                Some(flavor) => WasteFrees {
                    vcpus: flavor.vcpus,
                    memory_gb: flavor.ram_mib / MIB_IN_A_GB,
                    disk_gb: flavor.disk_gb,
                    ..WasteFrees::default()
                },
                None => WasteFrees::default(),
            };
            to_waste_item(row, waste_since(row), frees, Some(flavor_id), None)
        })
        .collect();

    let images: Vec<WasteItem> = input
        .images
        .iter()
        .filter(|row| is_image_waste(row, input.images_in_use, now))
        .map(|row| {
            to_waste_item(
                row,
                image_age(row),
                WasteFrees {
                    storage_gb: gb_of(row),
                    ..WasteFrees::default()
                },
                None,
                None,
            )
        })
        .collect();

    let snapshots: Vec<WasteItem> = input
        .snapshots
        .iter()
        .filter(|row| is_snapshot_waste(row, now))
        .map(|row| {
            to_waste_item(
                row,
                snapshot_age(row),
                WasteFrees {
                    storage_gb: gb_of(row),
                    ..WasteFrees::default()
                },
                None,
                None,
            )
        })
        .collect();

    let price_list = input.price_list;
    vec![
        to_finding(
            WasteRule::MovableHost,
            input.movable_hosts.clone(),
            0,
            None,
            &|_| None,
        ),
        to_finding(
            WasteRule::ShutOffInstance,
            instances,
            input.instances.len(),
            None,
            &|item| {
                let flavor_id = item.flavor_id.clone().flatten();
                let flavor = flavor_of_item(item.region_name.as_deref(), flavor_id.as_ref())?;
                monthly_amount(
                    &holding_of(|holding| {
                        holding.flavors.push(FlavorHolding {
                            region_name: item.region_name.clone(),
                            flavor_id: text_of_fact(flavor_id.as_ref()),
                            name: flavor.name.clone(),
                            vcpus: Some(flavor.vcpus),
                            ram_mib: Some(flavor.ram_mib),
                            running: 1.0,
                            shut_off: 0.0,
                        });
                    }),
                    price_list,
                )
            },
        ),
        to_finding(
            WasteRule::UnattachedVolume,
            volumes,
            input.volumes.len(),
            None,
            &|item| {
                let kind =
                    text_of_fact(item.volume_type.clone().flatten().as_ref()).unwrap_or_default();
                monthly_amount(
                    &holding_of(|holding| {
                        holding.volume_gb_by_type.set(&kind, item.frees.storage_gb)
                    }),
                    price_list,
                )
            },
        ),
        to_finding(
            WasteRule::OldSnapshot,
            snapshots,
            input.snapshots.len(),
            (!input.snapshots_are_reported).then_some(WasteCannotTell::SnapshotsNotReported),
            &|item| {
                monthly_amount(
                    &holding_of(|holding| holding.snapshot_gb = item.frees.storage_gb),
                    price_list,
                )
            },
        ),
        to_finding(
            WasteRule::UnusedImage,
            images,
            input.images.len(),
            input
                .images_in_use
                .is_none()
                .then_some(WasteCannotTell::ImagesInUseNotReported),
            &|item| {
                monthly_amount(
                    &holding_of(|holding| holding.image_gb = item.frees.storage_gb),
                    price_list,
                )
            },
        ),
        to_finding(
            WasteRule::SpareFloatingIp,
            floating_ips,
            input.floating_ips.len(),
            None,
            &|_| {
                monthly_amount(
                    &holding_of(|holding| holding.floating_ips = 1.0),
                    price_list,
                )
            },
        ),
    ]
}

// ---------------------------------------------------------------------------
// What `OpenStackUsageRefresh.readWaste` works out of what it read
// ---------------------------------------------------------------------------

/// What the waste rules read of a cloud (`OpenStackWasteRows`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WasteRows {
    /// Available volumes, oldest first.
    pub volumes: Vec<WasteRow>,
    /// Floating IPs, oldest first.
    pub floating_ips: Vec<WasteRow>,
    /// Shut-off instances, oldest first.
    pub instances: Vec<WasteRow>,
    /// Active images, oldest first.
    pub images: Vec<WasteRow>,
    /// Available snapshots, oldest first.
    pub snapshots: Vec<WasteRow>,
    /// The image each group of instances says it booted from.
    pub instance_image_ids: Vec<Option<String>>,
    /// The image each group of volumes says it came from.
    pub volume_image_ids: Vec<Option<String>>,
    /// Instances and bootable volumes whose row says nothing of an image, which is the agent's
    /// series.
    pub instances_not_saying: f64,
    /// Whether this cloud reports snapshots one by one: the agent's exporter reports only how many.
    pub snapshot_row_count: f64,
}

/// `OpenStackUsageRefresh.readWaste`, on what it read: the findings of a cloud's rows, its
/// hypervisors and flavors, and, where they were read, its instances by host.
pub fn read_waste(
    rows: &WasteRows,
    capacity: &CapacityRows,
    instances_on_hosts: Option<&[InstancesOnHost]>,
    usage_rows: &UsageRows,
    price_list: Option<&PriceList>,
    now: DateTime<Utc>,
) -> Vec<WasteFinding> {
    let hosts: Vec<CapacityHost> = capacity
        .hypervisors
        .iter()
        .map(read_capacity_host)
        .collect();
    let flavors: Vec<_> = capacity
        .flavors
        .iter()
        .map(|row| read_capacity_flavor(row, 0.0))
        .collect();
    let movable_flavors: Vec<MovableHostFlavor> = flavors
        .iter()
        .map(|flavor| MovableHostFlavor {
            region_name: flavor.region_name.clone(),
            flavor_id: flavor.id.clone(),
            resources: flavor.request.resources.clone(),
        })
        .collect();
    let mut flavor_rows = HashMap::new();
    for flavor in &usage_rows.flavors {
        flavor_rows.insert(
            flavor_usage_key(flavor.region_name.as_deref(), Some(&flavor.flavor_id)),
            flavor,
        );
    }
    let mut flavor_disks: HashMap<String, f64> = HashMap::new();
    for flavor in &flavors {
        flavor_disks.insert(
            flavor_usage_key(flavor.region_name.as_deref(), Some(&flavor.id)),
            or_zero(flavor.request.resources.get(RESOURCE_DISK_GB).copied()),
        );
    }
    let flavor_of = |region_name: Option<&str>, flavor_id: Option<&str>| {
        let key = flavor_usage_key(region_name, flavor_id);
        flavor_rows.get(&key).map(|row| WasteFlavor {
            name: row.name.clone(),
            vcpus: or_zero(row.vcpus),
            ram_mib: or_zero(row.memory_bytes) / BYTES_IN_A_MIB,
            disk_gb: or_zero(flavor_disks.get(&key).copied()),
        })
    };
    let images_in_use = images_in_use(
        &rows.instance_image_ids,
        &rows.volume_image_ids,
        rows.instances_not_saying,
    );
    waste_findings(&WasteInput {
        volumes: &rows.volumes,
        floating_ips: &rows.floating_ips,
        instances: &rows.instances,
        images: &rows.images,
        snapshots: &rows.snapshots,
        flavor_of: &flavor_of,
        images_in_use: images_in_use.as_ref(),
        snapshots_are_reported: rows.snapshot_row_count > 0.0,
        movable_hosts: instances_on_hosts
            .map(|instances| movable_hosts(&hosts, instances, &movable_flavors))
            .unwrap_or_default(),
        price_list,
        now,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use serde_json::json;

    fn at(day: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 6, day, 0, 0, 0)
            .single()
            .unwrap_or_default()
    }

    fn row(status: &str, facts: Value, created_at: DateTime<Utc>) -> WasteRow {
        WasteRow {
            external_id: "x".to_string(),
            status: Some(status.to_string()),
            created_at: Some(created_at.timestamp_millis()),
            facts: Some(facts),
            ..WasteRow::default()
        }
    }

    #[test]
    fn a_volume_is_named_only_when_it_says_it_is_attached_to_nothing() {
        let now = at(30);
        let old = Utc
            .with_ymd_and_hms(2026, 4, 1, 0, 0, 0)
            .single()
            .unwrap_or_default();
        assert!(is_volume_waste(
            &row("available", json!({ "attachedToInstance": null }), old),
            now
        ));
        assert!(!is_volume_waste(&row("available", json!({}), old), now));
        assert!(!is_volume_waste(
            &row("available", json!({ "attachedToInstance": "i-1" }), old),
            now
        ));
        assert!(!is_volume_waste(
            &row("in-use", json!({ "attachedToInstance": "" }), old),
            now
        ));
        // Too young.
        assert!(!is_volume_waste(
            &row("available", json!({ "attachedToInstance": false }), at(20)),
            now
        ));
        // Cinder's own.
        let mut cached = row("available", json!({ "attachedToInstance": null }), old);
        cached.name = Some("IMAGE-0a1b2c3d-0000-4000-8000-00000000000f".to_string());
        assert!(!is_volume_waste(&cached, now));
        cached.name = Some("image-0a1b2c3d-0000-4000-8000-00000000000".to_string());
        assert!(is_volume_waste(&cached, now));
    }

    #[test]
    fn the_cloud_s_clock_says_since_when_unless_a_change_was_really_seen() {
        let first = at(1).timestamp_millis();
        let mut seen = WasteRow {
            created_at: Some(first),
            state_changed_at: Some(first + 5 * 60 * 1000),
            facts: Some(json!({ "updatedAt": "2026-05-01T00:00:00Z" })),
            ..WasteRow::default()
        };
        let may = Utc
            .with_ymd_and_hms(2026, 5, 1, 0, 0, 0)
            .single()
            .unwrap_or_default();
        assert_eq!(waste_since(&seen), Some(may.timestamp_millis() as f64));
        seen.state_changed_at = Some(at(10).timestamp_millis());
        assert_eq!(waste_since(&seen), Some(at(10).timestamp_millis() as f64));
        seen.facts = Some(json!({ "updatedAt": "" }));
        assert_eq!(waste_since(&seen), Some(at(10).timestamp_millis() as f64));
        seen.facts = Some(json!({ "updatedAt": 86_400_000.7 }));
        assert_eq!(waste_since(&seen), Some(at(10).timestamp_millis() as f64));
        seen.state_changed_at = None;
        assert_eq!(waste_since(&seen), Some(86_400_000.0));
    }

    #[test]
    fn no_image_is_unused_where_an_instance_does_not_say_what_it_booted_from() {
        assert_eq!(images_in_use(&[Some("a".to_string())], &[], 1.0), None);
        let used = images_in_use(
            &[Some("a".to_string()), None, Some(String::new())],
            &[Some("b".to_string())],
            0.0,
        );
        assert_eq!(
            used,
            Some(HashSet::from(["a".to_string(), "b".to_string()]))
        );
    }

    #[test]
    fn movable_hosts_rejects_huge_finite_instance_counts_without_oom() {
        let mut inventories = std::collections::BTreeMap::new();
        inventories.insert(
            RESOURCE_VCPU.to_string(),
            Inventory {
                total: 100.0,
                reserved: 0.0,
                allocation_ratio: 1.0,
                used: 1.0,
                min_unit: Some(1.0),
                max_unit: Some(100.0),
                step_size: Some(1.0),
            },
        );
        inventories.insert(
            RESOURCE_MEMORY_MB.to_string(),
            Inventory {
                total: 100_000.0,
                reserved: 0.0,
                allocation_ratio: 1.0,
                used: 1_000.0,
                min_unit: Some(1.0),
                max_unit: Some(100_000.0),
                step_size: Some(1.0),
            },
        );
        let host = |name: &str, count: f64| CapacityHost {
            name: name.to_string(),
            region_name: Some("RegionOne".to_string()),
            zone: Some("nova".to_string()),
            state: HostState::Up,
            aggregates: Vec::new(),
            instance_count: count,
            inventories: inventories.clone(),
        };
        let hosts = [host("hv-1", 1.0), host("hv-2", 0.0)];
        let mut flavor_res = JsRecord::new();
        flavor_res.set(RESOURCE_VCPU, 1.0);
        flavor_res.set(RESOURCE_MEMORY_MB, 1_000.0);
        let flavors = [MovableHostFlavor {
            region_name: Some("RegionOne".to_string()),
            flavor_id: "flv-1".to_string(),
            resources: flavor_res,
        }];
        let on_hosts = [InstancesOnHost {
            hypervisor_name: "hv-1".to_string(),
            region_name: Some("RegionOne".to_string()),
            flavor_id: Some("flv-1".to_string()),
            count: 1e18,
            moving_count: 0.0,
        }];
        let items = movable_hosts(&hosts, &on_hosts, &flavors);
        assert!(items.is_empty());
    }
}
