//! HOW MANY MORE FIT (Node's `Common/Types/OpenStack/OpenStackCapacity.ts`).
//!
//! What Placement would decide, worked out host by host:
//!
//! - capacity = (total - reserved) * allocation_ratio, for each provider and resource class;
//! - room for an instance = what it asks for fits inside capacity - used, in every class it
//!   asks for, on one host, and each amount is one the inventory allows.
//!
//! These are allocations, what has been promised, never what is busy. A resource class is only
//! a name here: a bare metal flavor asking for one `CUSTOM_BAREMETAL_GOLD` reads as any other.
//!
//! What only the probe reads of Placement's answers (`readOpenStackAllocationCandidates`,
//! `getOpenStackPlacementAnswer`, `getOpenStackCandidatesQuery`) is not here: the probe writes
//! its answer into the flavor's row, which [`crate::capacity_snapshot`] reads.

use crate::health_rules::{is_admin_disabled, is_service_down, short_host_name};
use crate::js::to_amount;
use ou_kubernetes::js_builtins::{
    compare_code_units, locale_compare_default, serialize_number, serialize_optional_number,
    JsRecord,
};
use serde::ser::SerializeMap;
use serde::{Deserialize, Serialize, Serializer};
use serde_json::{Map, Value};
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};

/// Placement's virtual CPUs (`OPENSTACK_RESOURCE_VCPU`).
pub const RESOURCE_VCPU: &str = "VCPU";
/// Placement's pinned CPUs (`OPENSTACK_RESOURCE_PCPU`).
pub const RESOURCE_PCPU: &str = "PCPU";
/// Placement's memory, in MB (`OPENSTACK_RESOURCE_MEMORY_MB`).
pub const RESOURCE_MEMORY_MB: &str = "MEMORY_MB";
/// Placement's local disk, in GB (`OPENSTACK_RESOURCE_DISK_GB`).
pub const RESOURCE_DISK_GB: &str = "DISK_GB";

/// What an instance can move onto another host with: a bare metal node's own class never can
/// (`OPENSTACK_HOST_FAILURE_RESOURCE_CLASSES`).
pub const HOST_FAILURE_RESOURCE_CLASSES: [&str; 4] = [
    RESOURCE_VCPU,
    RESOURCE_PCPU,
    RESOURCE_MEMORY_MB,
    RESOURCE_DISK_GB,
];

/// `Math.max(a, b)`: NaN when either is.
pub(crate) fn js_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a == b {
        // `Math.max(-0, 0)` is 0.
        if a.is_sign_negative() {
            b
        } else {
            a
        }
    } else {
        a.max(b)
    }
}

/// `Math.min(a, b)`: NaN when either is.
pub(crate) fn js_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a == b {
        // `Math.min(-0, 0)` is -0.
        if a.is_sign_negative() {
            a
        } else {
            b
        }
    } else {
        a.min(b)
    }
}

/// Total ascending order on `f64` matching JS numeric comparisons on finite values (`-0.0 == 0.0`),
/// never overflowing subtraction or panicking on `NaN` (which sorts last).
pub(crate) fn compare_f64_asc(first: f64, second: f64) -> Ordering {
    match (first.is_nan(), second.is_nan()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => {
            let a = if first == 0.0 { 0.0 } else { first };
            let b = if second == 0.0 { 0.0 } else { second };
            a.total_cmp(&b)
        }
    }
}

/// Total descending order on `f64` (largest first, `NaN` last).
pub(crate) fn compare_f64_desc(first: f64, second: f64) -> Ordering {
    match (first.is_nan(), second.is_nan()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => {
            let a = if first == 0.0 { 0.0 } else { first };
            let b = if second == 0.0 { 0.0 } else { second };
            b.total_cmp(&a)
        }
    }
}

/// `value || 0` of a number: 0 for 0, -0 and NaN.
pub(crate) fn or_zero(value: Option<f64>) -> f64 {
    value
        .filter(|value| *value != 0.0 && !value.is_nan())
        .unwrap_or(0.0)
}

/// A JavaScript object of numbers, keyed by a name the cloud chose, written as
/// `JSON.stringify` writes it.
pub(crate) fn serialize_number_record<S: Serializer>(
    record: &JsRecord<f64>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    struct Number(f64);
    impl Serialize for Number {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serialize_number(&self.0, serializer)
        }
    }
    let entries = record.entries();
    let mut map = serializer.serialize_map(Some(entries.len()))?;
    for (key, value) in entries {
        map.serialize_entry(key, &Number(*value))?;
    }
    map.end()
}

/// `record[key]` of a JavaScript object of numbers, or 0 when it has none (`record[key] || 0`).
pub(crate) fn record_or_zero(record: &JsRecord<f64>, key: &str) -> f64 {
    or_zero(record.get(key).copied())
}

/// `addToOwnTotal`: adds `amount` to the total kept under `name`.
pub(crate) fn add_to_total(totals: &mut JsRecord<f64>, name: &str, amount: f64) {
    let total = totals.get(name).copied().unwrap_or(0.0);
    totals.set(name, total + amount);
}

/// `record[key] = value` of a plain JavaScript object: a key named `__proto__` is not kept,
/// since assigning a number to it does nothing.
pub(crate) fn assign(record: &mut JsRecord<f64>, key: &str, value: f64) {
    if key != "__proto__" {
        record.set(key, value);
    }
}

/// A map that keeps the order its keys were first set in, as a JavaScript `Map` does.
#[derive(Debug, Clone)]
pub(crate) struct OrderedMap<V> {
    entries: Vec<(String, V)>,
    positions: HashMap<String, usize>,
}

impl<V> Default for OrderedMap<V> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            positions: HashMap::new(),
        }
    }
}

impl<V> OrderedMap<V> {
    /// The value under `key`, made with `make` the first time.
    pub(crate) fn entry_or(&mut self, key: &str, make: impl FnOnce() -> V) -> &mut V {
        let at = match self.positions.get(key) {
            Some(at) => *at,
            None => {
                self.positions.insert(key.to_string(), self.entries.len());
                self.entries.push((key.to_string(), make()));
                self.entries.len() - 1
            }
        };
        // `at` is always an index of `entries`: it was just pushed or recorded when pushed.
        &mut self.entries[at].1
    }

    /// The value under `key`.
    pub(crate) fn get(&self, key: &str) -> Option<&V> {
        self.positions
            .get(key)
            .and_then(|at| self.entries.get(*at))
            .map(|(_, value)| value)
    }

    /// The entries, in the order their keys were first set.
    pub(crate) fn into_entries(self) -> Vec<(String, V)> {
        self.entries
    }

    /// The values, in the order their keys were first set.
    pub(crate) fn into_values(self) -> Vec<V> {
        self.entries.into_iter().map(|(_, value)| value).collect()
    }
}

// ---------------------------------------------------------------------------
// One resource class on one provider
// ---------------------------------------------------------------------------

/// What a provider holds of one resource class (`OpenStackInventory`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Inventory {
    /// What it has.
    #[serde(serialize_with = "serialize_number")]
    pub total: f64,
    /// What it keeps back.
    #[serde(serialize_with = "serialize_number")]
    pub reserved: f64,
    /// How far past what it has Placement promises.
    #[serde(serialize_with = "serialize_number")]
    pub allocation_ratio: f64,
    /// What is allocated.
    #[serde(serialize_with = "serialize_number")]
    pub used: f64,
    /// The smallest allocation it takes; 1 when not known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_unit: Option<f64>,
    /// The largest allocation it takes; its total when not known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_unit: Option<f64>,
    /// What every allocation is a multiple of; 1 when not known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step_size: Option<f64>,
}

/// A provider's inventories, by resource class (`OpenStackInventories`).
pub type Inventories = BTreeMap<String, Inventory>;

/// `getOpenStackInventoryCapacity`: what Placement will promise, whatever it has promised.
pub fn inventory_capacity(inventory: &Inventory) -> f64 {
    js_max(
        0.0,
        (inventory.total - inventory.reserved) * inventory.allocation_ratio,
    )
}

/// `getOpenStackInventoryFree`: what is left to promise, never below nothing.
pub fn inventory_free(inventory: &Inventory) -> f64 {
    js_max(0.0, inventory_capacity(inventory) - inventory.used)
}

/// `canInventoryTakeAmount`: whether one allocation of `amount` is one it could ever take.
fn can_inventory_take_amount(inventory: &Inventory, amount: f64) -> bool {
    let step_size = or_zero(inventory.step_size);
    let step_size = if step_size == 0.0 { 1.0 } else { step_size };
    amount <= inventory.max_unit.unwrap_or(inventory.total)
        && amount >= inventory.min_unit.unwrap_or(1.0)
        && amount % step_size == 0.0
}

/// How many instances of one size a host has room for (`OpenStackFitOnHost`).
#[derive(Debug, Clone, PartialEq)]
pub struct FitOnHost {
    /// The count.
    pub fit: f64,
    /// The class that stopped it, the lowest count of those asked for.
    pub limited_by: Option<String>,
}

/// `getOpenStackFitOnHost`: each class asked for gives a count, and the lowest is the answer,
/// because an instance needs all of them on one host. A class the host has no inventory of, or
/// an amount past `max_unit`, is none at all.
pub fn fit_on_host(inventories: &Inventories, resources: &JsRecord<f64>) -> FitOnHost {
    let mut fit: Option<f64> = None;
    let mut limited_by: Option<String> = None;
    for (resource_class, amount) in resources.entries() {
        let amount = *amount;
        // `!(amount > 0)`: NaN too.
        if amount.is_nan() || amount <= 0.0 {
            continue;
        }
        let count = match inventories.get(resource_class) {
            Some(inventory) if can_inventory_take_amount(inventory, amount) => {
                (inventory_free(inventory) / amount).floor()
            }
            _ => 0.0,
        };
        if fit.is_none_or(|fit| count < fit) {
            fit = Some(count);
            limited_by = Some(resource_class.to_string());
        }
    }
    FitOnHost {
        fit: fit.unwrap_or(0.0),
        limited_by,
    }
}

// ---------------------------------------------------------------------------
// What a flavor asks Placement for
// ---------------------------------------------------------------------------

/// What Nova asks Placement for an instance of a flavor (`OpenStackFlavorRequest`).
#[derive(Debug, Clone, PartialEq)]
pub struct FlavorRequest {
    /// The amount of each resource class.
    pub resources: JsRecord<f64>,
    /// The traits a host must have.
    pub required_traits: Vec<String>,
    /// The traits a host must not have.
    pub forbidden_traits: Vec<String>,
}

/// A flavor's size, as `getOpenStackFlavorRequest` reads it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FlavorSize<'a> {
    /// Its vCPUs.
    pub vcpus: Option<f64>,
    /// Its memory, in MiB.
    pub ram_mib: Option<f64>,
    /// Its root disk, in GiB.
    pub disk_gib: Option<f64>,
    /// Its ephemeral disk, in GiB.
    pub ephemeral_gib: Option<f64>,
    /// Its swap, in MiB.
    pub swap_mib: Option<f64>,
    /// Its extra specs, in the order its object lists them.
    pub extra_specs: &'a [(String, Value)],
}

/// `isGroupPrefix`: `"resources"`, or `"resources1"`, `"resources_gpu"`: a request group's own
/// suffix.
fn is_group_prefix(prefix: &str, word: &str) -> bool {
    prefix.strip_prefix(word).is_some_and(|suffix| {
        suffix
            .bytes()
            .all(|byte| byte == b'_' || byte == b'-' || byte.is_ascii_alphanumeric())
    })
}

/// `Array.from(set).sort()`.
fn sorted_traits(traits: Vec<String>) -> Vec<String> {
    let mut traits = traits;
    traits.sort_by(|a, b| compare_code_units(a, b));
    traits
}

/// `set.add(trait)`.
fn add_trait(traits: &mut Vec<String>, name: &str) {
    if !traits.iter().any(|known| known == name) {
        traits.push(name.to_string());
    }
}

/// `getOpenStackFlavorRequest`: what Nova asks Placement for an instance of this flavor booted
/// from an image, as `nova.scheduler.utils.resources_from_request_spec` works it out: VCPU (or
/// PCPU for `hw:cpu_policy=dedicated`), MEMORY_MB, and DISK_GB as root + ephemeral + swap
/// rounded up to a GB; `resources:<class>=<n>` in place of what it would ask, a numbered group
/// adding to it, and `trait:<name>=required|forbidden`.
pub fn flavor_request(size: &FlavorSize<'_>) -> FlavorRequest {
    let spec = |name: &str| {
        size.extra_specs
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value)
    };
    let is_spec = |name: &str, value: &str| spec(name).and_then(Value::as_str) == Some(value);
    let vcpus = or_zero(size.vcpus);
    let is_pinned = is_spec("hw:cpu_policy", "dedicated");

    let mut resources: JsRecord<f64> = JsRecord::new();
    resources.set(
        if is_pinned {
            RESOURCE_PCPU
        } else {
            RESOURCE_VCPU
        },
        vcpus,
    );
    resources.set(RESOURCE_MEMORY_MB, or_zero(size.ram_mib));
    resources.set(
        RESOURCE_DISK_GB,
        or_zero(size.disk_gib)
            + or_zero(size.ephemeral_gib)
            + (or_zero(size.swap_mib) / 1024.0).ceil(),
    );

    if is_pinned && is_spec("hw:emulator_threads_policy", "isolate") {
        resources.set(RESOURCE_PCPU, vcpus + 1.0);
    }

    let mut required: Vec<String> = Vec::new();
    let mut forbidden: Vec<String> = Vec::new();
    if is_spec("hw:cpu_thread_policy", "isolate") {
        add_trait(&mut forbidden, "HW_CPU_HYPERTHREADING");
    } else if is_spec("hw:cpu_thread_policy", "require") {
        add_trait(&mut required, "HW_CPU_HYPERTHREADING");
    }

    // Collect unnumbered `resources:<class>` overrides and numbered `resourcesN:<class>` additions
    // in a single pass so `JsRecord` keeps the first-seen key order of `size.extra_specs`
    // (matching Node), while applying unnumbered overrides before numbered additions so
    // alphabetical key ordering (e.g. `BTreeMap` putting `resources1:` before `resources:`) cannot
    // clobber numbered additions.
    let mut resource_overrides: HashMap<&str, f64> = HashMap::new();
    let mut resource_additions: HashMap<&str, f64> = HashMap::new();
    let mut resource_order: Vec<&str> = Vec::new();
    for (key, value) in size.extra_specs {
        let Some((prefix, name)) = key.split_once(':') else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        if is_group_prefix(prefix, "resources") {
            if let Some(amount) = to_amount(Some(value)) {
                if !resource_order.contains(&name) {
                    resource_order.push(name);
                }
                if prefix == "resources" {
                    resource_overrides.insert(name, amount);
                } else {
                    *resource_additions.entry(name).or_insert(0.0) += amount;
                }
            }
        } else if is_group_prefix(prefix, "trait") {
            match value.as_str() {
                Some("required") => add_trait(&mut required, name),
                Some("forbidden") => add_trait(&mut forbidden, name),
                _ => {}
            }
        }
    }
    for name in resource_order {
        let base = resource_overrides
            .get(name)
            .copied()
            .unwrap_or_else(|| record_or_zero(&resources, name));
        let added = resource_additions.get(name).copied().unwrap_or(0.0);
        assign(&mut resources, name, base + added);
    }

    FlavorRequest {
        resources: resources
            .entries()
            .into_iter()
            .filter(|(_, amount)| **amount > 0.0)
            .map(|(key, amount)| (key.to_string(), *amount))
            .collect(),
        required_traits: sorted_traits(required),
        forbidden_traits: sorted_traits(forbidden),
    }
}

/// `parseOpenStackResourcesQuery`: `"VCPU:1,MEMORY_MB:2048,DISK_GB:20"`, as a query names them
/// and a label carries them.
pub fn parse_resources_query(text: Option<&str>) -> JsRecord<f64> {
    let mut resources: JsRecord<f64> = JsRecord::new();
    for part in text.unwrap_or("").split(',') {
        let Some(colon) = part.find(':').filter(|colon| *colon > 0) else {
            continue;
        };
        let amount = to_amount(Some(&Value::String(part[colon + 1..].to_string())));
        if let Some(amount) = amount.filter(|amount| *amount > 0.0) {
            assign(
                &mut resources,
                ou_kubernetes::js_builtins::trim(&part[..colon]),
                amount,
            );
        }
    }
    resources
}

// ---------------------------------------------------------------------------
// A host, and what it adds up to
// ---------------------------------------------------------------------------

/// Whether a host's capacity counts (`OpenStackCapacityHostState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HostState {
    /// It can give.
    Up,
    /// It stopped reporting, and its numbers are the last it had.
    Lost,
    /// Someone disabled it: planned work.
    Disabled,
}

/// A host as capacity reads it (`OpenStackCapacityHost`).
#[derive(Debug, Clone, PartialEq)]
pub struct CapacityHost {
    /// Its name.
    pub name: String,
    /// Its region, when it has one.
    pub region_name: Option<String>,
    /// Its zone, `None` when nothing has said.
    pub zone: Option<String>,
    /// Its aggregates.
    pub aggregates: Vec<String>,
    /// Whether it can give.
    pub state: HostState,
    /// The instances on it.
    pub instance_count: f64,
    /// What it holds of Placement, by resource class.
    pub inventories: Inventories,
}

/// `getOpenStackCapacityHostState`: a lost host's numbers keep arriving, as the last it had,
/// and a disabled one takes nothing on. Someone disabling a host reads first.
pub fn host_state(status: Option<&str>, admin_state: Option<&str>) -> HostState {
    if is_admin_disabled(admin_state) {
        HostState::Disabled
    } else if is_service_down(status, admin_state) {
        HostState::Lost
    } else {
        HostState::Up
    }
}

const INVENTORY_FACT_PREFIX: &str = "inventory:";

/// One class's numbers, as the facts hold them.
#[derive(Debug, Default)]
struct InventoryReading {
    total: Option<f64>,
    reserved: Option<f64>,
    ratio: Option<f64>,
    used: Option<f64>,
    seen: Option<f64>,
}

/// `readOpenStackInventories`: what a hypervisor's row holds of Placement, one fact per number.
/// Half a reading is no reading, and a class not seen within two hours of the row's newest is
/// one the provider stopped having.
pub fn read_inventories(facts: Option<&Map<String, Value>>) -> Inventories {
    let mut readings: BTreeMap<String, InventoryReading> = BTreeMap::new();
    let mut newest_seen = 0.0_f64;
    for (key, value) in facts.into_iter().flatten() {
        if !key.starts_with(INVENTORY_FACT_PREFIX) {
            continue;
        }
        let Some(value) = value.as_f64().filter(|_| value.is_number()) else {
            continue;
        };
        let Some(last_colon) = key.rfind(':') else {
            continue;
        };
        if last_colon <= INVENTORY_FACT_PREFIX.len() {
            continue;
        }
        let resource_class = &key[INVENTORY_FACT_PREFIX.len()..last_colon];
        let field = &key[last_colon + 1..];
        let reading = readings.entry(resource_class.to_string()).or_default();
        match field {
            "total" => reading.total = Some(value),
            "reserved" => reading.reserved = Some(value),
            "ratio" => reading.ratio = Some(value),
            "used" => reading.used = Some(value),
            "seen" => {
                reading.seen = Some(value);
                if value > newest_seen {
                    newest_seen = value;
                }
            }
            _ => {}
        }
    }

    let mut inventories = Inventories::new();
    for (resource_class, reading) in readings {
        let Some(total) = reading.total else {
            continue;
        };
        // Two hours of grace: the one it was last seen in may only just have ended.
        if reading.seen.is_some_and(|seen| newest_seen - seen > 2.0) {
            continue;
        }
        inventories.insert(
            resource_class,
            Inventory {
                total,
                reserved: reading.reserved.unwrap_or(0.0),
                allocation_ratio: reading.ratio.unwrap_or(1.0),
                used: reading.used.unwrap_or(0.0),
                min_unit: None,
                max_unit: None,
                step_size: None,
            },
        );
    }
    inventories
}

// ---------------------------------------------------------------------------
// How many of a flavor fit, across hosts
// ---------------------------------------------------------------------------

/// `getOpenStackCapacityZoneKey`: a host nothing has placed in a zone is in "".
pub fn zone_key(zone: Option<&str>) -> &str {
    zone.unwrap_or("")
}

/// How many of a flavor fit (`OpenStackFlavorFit`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FlavorFit {
    /// Counted host by host, over the hosts that can give.
    pub fits: f64,
    /// The hosts with room for one.
    pub hosts_with_room: f64,
    /// As if all of it were on one host.
    pub fits_if_one_pool: f64,
    /// What the hosts someone disabled would add once enabled again.
    pub fits_on_disabled_hosts: f64,
    /// Whether any host could hold one at all, even empty.
    pub fits_on_an_empty_host: bool,
    /// Which class stops it on most hosts with no room.
    pub limited_by: Option<String>,
    /// By zone.
    pub by_zone: JsRecord<f64>,
    /// By aggregate.
    pub by_aggregate: JsRecord<f64>,
}

/// `emptyInventoriesOf`: a host's inventories with nothing allocated.
fn empty_inventories_of(host: &CapacityHost) -> Inventories {
    host.inventories
        .iter()
        .map(|(resource_class, inventory)| {
            (
                resource_class.clone(),
                Inventory {
                    used: 0.0,
                    ..*inventory
                },
            )
        })
        .collect()
}

/// `getOpenStackFlavorFit`: how many of a flavor asking for `resources` fit on `hosts`.
pub fn flavor_fit(resources: &JsRecord<f64>, hosts: &[&CapacityHost]) -> FlavorFit {
    let mut result = FlavorFit::default();
    let mut free_by_class: JsRecord<f64> = JsRecord::new();
    let mut limited_by: JsRecord<f64> = JsRecord::new();
    let classes: Vec<(&str, f64)> = resources
        .entries()
        .into_iter()
        .filter(|(_, amount)| **amount > 0.0)
        .map(|(class, amount)| (class, *amount))
        .collect();

    if classes.is_empty() {
        return result;
    }

    for host in hosts {
        if !result.fits_on_an_empty_host
            && fit_on_host(&empty_inventories_of(host), resources).fit > 0.0
        {
            result.fits_on_an_empty_host = true;
        }

        let on_host = fit_on_host(&host.inventories, resources);

        match host.state {
            HostState::Disabled => {
                result.fits_on_disabled_hosts += on_host.fit;
                continue;
            }
            HostState::Lost => continue,
            HostState::Up => {}
        }

        add_to_total(
            &mut result.by_zone,
            zone_key(host.zone.as_deref()),
            on_host.fit,
        );
        for aggregate in &host.aggregates {
            add_to_total(&mut result.by_aggregate, aggregate, on_host.fit);
        }

        result.fits += on_host.fit;

        if on_host.fit > 0.0 {
            result.hosts_with_room += 1.0;
        } else if let Some(class) = &on_host.limited_by {
            add_to_total(&mut limited_by, class, 1.0);
        }

        for (resource_class, _) in &classes {
            if let Some(inventory) = host.inventories.get(*resource_class) {
                let free = record_or_zero(&free_by_class, resource_class);
                free_by_class.set(resource_class, free + inventory_free(inventory));
            }
        }
    }

    let mut fits_if_one_pool: Option<f64> = None;
    for (resource_class, amount) in &classes {
        let count = (record_or_zero(&free_by_class, resource_class) / amount).floor();
        fits_if_one_pool = Some(fits_if_one_pool.map_or(count, |fewest| js_min(fewest, count)));
    }
    result.fits_if_one_pool = fits_if_one_pool.unwrap_or(0.0);

    let mut classes_stopping: Vec<(&str, &f64)> = limited_by.entries();
    classes_stopping.sort_by(|a, b| compare_code_units(a.0, b.0));
    let mut most_hosts = 0.0;
    for (resource_class, hosts) in classes_stopping {
        if *hosts > most_hosts {
            most_hosts = *hosts;
            result.limited_by = Some(resource_class.to_string());
        }
    }

    result
}

// ---------------------------------------------------------------------------
// What a provider, a zone, an aggregate, a region and a cloud add up to
// ---------------------------------------------------------------------------

/// What a rollup adds up (`OpenStackCapacityScope`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CapacityScope {
    /// The whole cloud.
    Cloud,
    /// A region.
    Region,
    /// An availability zone.
    Zone,
    /// A host aggregate.
    Aggregate,
}

/// What a set of hosts holds of one resource class (`OpenStackCapacityResource`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CapacityResource {
    /// The class.
    pub resource_class: String,
    /// What Placement will promise, on the hosts that can give.
    #[serde(serialize_with = "serialize_number")]
    pub capacity: f64,
    /// What it has promised there.
    #[serde(serialize_with = "serialize_number")]
    pub used: f64,
    /// What is left to promise there.
    #[serde(serialize_with = "serialize_number")]
    pub free: f64,
    /// `used` of `capacity`, in percent.
    #[serde(serialize_with = "serialize_optional_number")]
    pub percent: Option<f64>,
    /// What lost and disabled hosts hold: not room, and those instances exist.
    #[serde(serialize_with = "serialize_number")]
    pub used_on_other_hosts: f64,
    /// The hosts' own size, before any ratio.
    #[serde(serialize_with = "serialize_number")]
    pub physical: f64,
    /// `capacity / physical`.
    #[serde(serialize_with = "serialize_optional_number")]
    pub allocation_ratio: Option<f64>,
    /// The lowest ratio set on any of the hosts.
    #[serde(serialize_with = "serialize_optional_number")]
    pub lowest_ratio: Option<f64>,
    /// The highest.
    #[serde(serialize_with = "serialize_optional_number")]
    pub highest_ratio: Option<f64>,
}

/// What a cloud, a region, a zone or an aggregate adds up to (`OpenStackCapacityRollup`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CapacityRollup {
    /// What it adds up.
    pub scope: CapacityScope,
    /// Its name: "" for the cloud, and for the hosts of a region that are in no zone.
    pub name: String,
    /// Its region.
    pub region_name: Option<String>,
    /// Its hosts.
    pub host_count: usize,
    /// Of them, those lost.
    pub lost_host_count: usize,
    /// Of them, those disabled.
    pub disabled_host_count: usize,
    /// The instances on them.
    #[serde(serialize_with = "serialize_number")]
    pub instance_count: f64,
    /// What they hold, the classes every page knows first.
    pub resources: Vec<CapacityResource>,
}

/// One class's sums over a rollup's hosts.
#[derive(Debug, Default)]
struct ClassTotals {
    capacity: f64,
    used: f64,
    free: f64,
    used_on_other_hosts: f64,
    physical: f64,
    lowest_ratio: Option<f64>,
    highest_ratio: Option<f64>,
}

/// `getOpenStackCapacityRollup`.
pub fn capacity_rollup(
    scope: CapacityScope,
    name: &str,
    region_name: Option<&str>,
    hosts: &[&CapacityHost],
) -> CapacityRollup {
    let mut by_class: OrderedMap<ClassTotals> = OrderedMap::default();
    let mut rollup = CapacityRollup {
        scope,
        name: name.to_string(),
        region_name: region_name.map(str::to_string),
        host_count: hosts.len(),
        lost_host_count: 0,
        disabled_host_count: 0,
        instance_count: 0.0,
        resources: Vec::new(),
    };

    for host in hosts {
        rollup.instance_count += host.instance_count;
        match host.state {
            HostState::Lost => rollup.lost_host_count += 1,
            HostState::Disabled => rollup.disabled_host_count += 1,
            HostState::Up => {}
        }
        for (resource_class, inventory) in &host.inventories {
            let totals = by_class.entry_or(resource_class, ClassTotals::default);
            if host.state == HostState::Up {
                totals.capacity += inventory_capacity(inventory);
                totals.used += inventory.used;
                totals.free += inventory_free(inventory);
                totals.physical += js_max(0.0, inventory.total - inventory.reserved);
                let ratio = inventory.allocation_ratio;
                totals.lowest_ratio = Some(totals.lowest_ratio.map_or(ratio, |r| js_min(r, ratio)));
                totals.highest_ratio =
                    Some(totals.highest_ratio.map_or(ratio, |r| js_max(r, ratio)));
            } else {
                totals.used_on_other_hosts += inventory.used;
            }
        }
    }

    let mut classes = by_class.into_entries();
    classes.sort_by(|a, b| compare_resource_classes(&a.0, &b.0));
    rollup.resources = classes
        .into_iter()
        .map(|(resource_class, totals)| CapacityResource {
            resource_class,
            capacity: totals.capacity,
            used: totals.used,
            free: totals.free,
            percent: crate::health_rules::percent_of(Some(totals.used), Some(totals.capacity)),
            used_on_other_hosts: totals.used_on_other_hosts,
            physical: totals.physical,
            allocation_ratio: (totals.physical > 0.0).then_some(totals.capacity / totals.physical),
            lowest_ratio: totals.lowest_ratio,
            highest_ratio: totals.highest_ratio,
        })
        .collect();

    rollup
}

/// `compareResourceClasses`: the classes every page knows first, then whatever else a cloud
/// has, in order of name.
pub fn compare_resource_classes(first: &str, second: &str) -> Ordering {
    let rank = |class: &str| {
        HOST_FAILURE_RESOURCE_CLASSES
            .iter()
            .position(|known| *known == class)
    };
    match (rank(first), rank(second)) {
        (Some(a), Some(b)) => a.cmp(&b),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => locale_compare_default(first, second),
    }
}

// ---------------------------------------------------------------------------
// Whether a zone can lose a host
// ---------------------------------------------------------------------------

/// Whether a zone can lose a host (`OpenStackHostFailureState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HostFailureState {
    /// It can lose its largest host and still fit what runs on it.
    CanLoseAHost,
    /// It cannot.
    CannotLoseAHost,
    /// Fewer than two hosts: there was never anywhere for its instances to go.
    TooFewHosts,
    /// Someone disabled a host here: planned work, which never pages.
    HostDisabled,
    /// Nothing here says what these hosts hold.
    NotReported,
}

/// One class of whether a zone can lose a host (`OpenStackHostFailureResource`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostFailureResource {
    /// The class.
    pub resource_class: String,
    /// Everything allocated here, on a lost host too.
    #[serde(serialize_with = "serialize_number")]
    pub used: f64,
    /// What the hosts that can give will promise.
    #[serde(serialize_with = "serialize_number")]
    pub capacity: f64,
    /// The largest of them.
    pub largest_host: String,
    /// What it will promise.
    #[serde(serialize_with = "serialize_number")]
    pub largest_host_capacity: f64,
    /// What would be left with it gone.
    #[serde(serialize_with = "serialize_number")]
    pub remaining: f64,
    /// How far short of `used` that is.
    #[serde(serialize_with = "serialize_number")]
    pub short_by: f64,
}

/// Whether a zone can lose a host (`OpenStackHostFailureHeadroom`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostFailureHeadroom {
    /// The answer.
    pub state: HostFailureState,
    /// The hosts that can give.
    pub running_host_count: usize,
    /// Each class's.
    pub resources: Vec<HostFailureResource>,
}

/// `getOpenStackHostFailureHeadroom`: whether these hosts could lose their largest and still
/// fit what runs on them, as VMware's Host failure asks of a cluster: what is allocated against
/// what would be left.
pub fn host_failure_headroom(hosts: &[&CapacityHost]) -> HostFailureHeadroom {
    let running_host_count = hosts
        .iter()
        .filter(|host| host.state == HostState::Up)
        .count();
    let has_disabled = hosts.iter().any(|host| host.state == HostState::Disabled);
    let mut result = HostFailureHeadroom {
        state: HostFailureState::NotReported,
        running_host_count,
        resources: Vec::new(),
    };

    if hosts.len() < 2 {
        result.state = HostFailureState::TooFewHosts;
        return result;
    }

    for resource_class in HOST_FAILURE_RESOURCE_CLASSES {
        let mut used = 0.0;
        let mut capacity = 0.0;
        let mut largest_host = String::new();
        let mut largest_host_capacity = 0.0;
        let mut is_held = false;
        for host in hosts {
            let Some(inventory) = host.inventories.get(resource_class) else {
                continue;
            };
            is_held = true;
            used += inventory.used;
            if host.state != HostState::Up {
                continue;
            }
            let host_capacity = inventory_capacity(inventory);
            capacity += host_capacity;
            if host_capacity > largest_host_capacity {
                largest_host_capacity = host_capacity;
                largest_host.clone_from(&host.name);
            }
        }
        if !is_held {
            continue;
        }
        let remaining = capacity - largest_host_capacity;
        result.resources.push(HostFailureResource {
            resource_class: resource_class.to_string(),
            used,
            capacity,
            largest_host,
            largest_host_capacity,
            remaining,
            short_by: js_max(0.0, used - remaining),
        });
    }

    if result.resources.is_empty() {
        return result;
    }
    if has_disabled {
        result.state = HostFailureState::HostDisabled;
        return result;
    }
    result.state = if result
        .resources
        .iter()
        .any(|resource| resource.short_by > 0.0)
    {
        HostFailureState::CannotLoseAHost
    } else {
        HostFailureState::CanLoseAHost
    };
    result
}

// ---------------------------------------------------------------------------
// Allocation beside what hosts really use
// ---------------------------------------------------------------------------

/// What a host really uses (`OpenStackHostRealUsage`): each one's peak over the time read, as
/// a share of the host's own threads or memory.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct HostRealUsage {
    /// Its CPU, in percent.
    pub cpu_percent: Option<f64>,
    /// Its memory, in percent.
    pub memory_percent: Option<f64>,
}

/// Allocation beside what a zone's hosts really use (`OpenStackOvercommitReading`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OvercommitReading {
    /// The class.
    pub resource_class: String,
    /// The ratio set, across the hosts with a reading.
    #[serde(serialize_with = "serialize_optional_number")]
    pub allocation_ratio: Option<f64>,
    /// What is really promised: allocated / the hosts' own size.
    #[serde(serialize_with = "serialize_optional_number")]
    pub allocated_ratio: Option<f64>,
    /// What the same hosts really use, on average at their peak.
    #[serde(serialize_with = "serialize_number")]
    pub real_percent: f64,
    /// The busiest one.
    #[serde(serialize_with = "serialize_number")]
    pub busiest_percent: f64,
    /// The hosts with a reading.
    pub hosts_with_reading: usize,
    /// The hosts that can give and hold the class.
    pub host_count: usize,
    /// The allocated ratio at which, at this load per instance, they would reach `line_percent`.
    #[serde(serialize_with = "serialize_optional_number")]
    pub ratio_at_line: Option<f64>,
    /// The line.
    #[serde(serialize_with = "serialize_number")]
    pub line_percent: f64,
}

/// Over half of a group's hosts have to report before anything is said of it
/// (`OVERCOMMIT_MINIMUM_HOST_SHARE`).
const OVERCOMMIT_MINIMUM_HOST_SHARE: f64 = 0.5;

/// `getOpenStackOvercommit`: for vCPUs and memory, what is promised beside what the hosts
/// really use, with `real_usage_by_host` keyed by each host's short name.
pub fn overcommit(
    hosts: &[&CapacityHost],
    real_usage_by_host: &HashMap<String, HostRealUsage>,
    cpu_line_percent: f64,
    memory_line_percent: f64,
) -> Vec<OvercommitReading> {
    let running: Vec<&&CapacityHost> = hosts
        .iter()
        .filter(|host| host.state == HostState::Up)
        .collect();
    let mut readings = Vec::new();

    let mut read =
        |resource_class: &str, line_percent: f64, real_of: fn(&HostRealUsage) -> Option<f64>| {
            let mut hosts_with_reading = 0_usize;
            let mut real_sum = 0.0;
            let mut busiest = 0.0;
            let mut used = 0.0;
            let mut physical = 0.0;
            let mut capacity = 0.0;
            let mut host_count = 0_usize;
            for host in &running {
                let Some(inventory) = host.inventories.get(resource_class) else {
                    continue;
                };
                host_count += 1;
                let real = real_usage_by_host
                    .get(&short_host_name(Some(&host.name)))
                    .and_then(real_of);
                let Some(real) = real.filter(|real| real.is_finite()) else {
                    continue;
                };
                hosts_with_reading += 1;
                real_sum += real;
                busiest = js_max(busiest, real);
                used += inventory.used;
                physical += js_max(0.0, inventory.total - inventory.reserved);
                capacity += inventory_capacity(inventory);
            }

            let too_few =
                (hosts_with_reading as f64) < (host_count as f64) * OVERCOMMIT_MINIMUM_HOST_SHARE;
            if hosts_with_reading == 0 || too_few {
                return;
            }

            let real_percent = real_sum / hosts_with_reading as f64;
            let allocated_ratio = (physical > 0.0).then_some(used / physical);
            readings.push(OvercommitReading {
                resource_class: resource_class.to_string(),
                allocation_ratio: (physical > 0.0).then_some(capacity / physical),
                allocated_ratio,
                real_percent,
                busiest_percent: busiest,
                hosts_with_reading,
                host_count,
                ratio_at_line: allocated_ratio
                    .filter(|ratio| *ratio > 0.0 && real_percent > 0.0)
                    .map(|ratio| (ratio * line_percent) / real_percent),
                line_percent,
            });
        };

    read(RESOURCE_VCPU, cpu_line_percent, |usage| usage.cpu_percent);
    read(RESOURCE_MEMORY_MB, memory_line_percent, |usage| {
        usage.memory_percent
    });

    readings
}

// ---------------------------------------------------------------------------
// Allocations that no instance explains
// ---------------------------------------------------------------------------

/// How many instances of a flavor a host holds (`OpenStackInstancesOnHost`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstancesOnHost {
    /// Their region.
    pub region_name: Option<String>,
    /// The host.
    pub hypervisor_name: String,
    /// Their flavor; `None` when the row doesn't say, and then the host can't be judged.
    pub flavor_id: Option<String>,
    /// How many.
    pub count: f64,
    /// Of them, those on their way somewhere.
    pub moving_count: f64,
}

/// What Placement holds on a host beyond what its instances explain
/// (`OpenStackHostAllocationMismatch`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostAllocationMismatch {
    /// The host's region.
    pub region_name: Option<String>,
    /// The host.
    pub hypervisor_name: String,
    /// vCPUs held beyond what its instances explain; below zero the other way.
    #[serde(serialize_with = "serialize_number")]
    pub vcpu_excess: f64,
    /// Memory, in MB, likewise.
    #[serde(serialize_with = "serialize_number")]
    pub memory_mb_excess: f64,
    /// The instances on it.
    #[serde(serialize_with = "serialize_number")]
    pub instance_count: f64,
}

/// One host's instances, as the flavors they run add up.
#[derive(Debug)]
struct ExpectedOnHost {
    vcpu: f64,
    memory_mb: f64,
    count: f64,
    can_judge: bool,
}

/// `getOpenStackAllocationMismatches`: whether what Placement holds on a host is what its
/// instances' flavors add up to, in vCPUs (VCPU and PCPU together) and memory. A host is left
/// unjudged when anything on it is moving, or an instance's flavor isn't one the cloud still
/// lists. `flavor_resources` is keyed `<region>/<flavor id>`.
pub fn allocation_mismatches(
    hosts: &[CapacityHost],
    instances: &[InstancesOnHost],
    flavor_resources: &HashMap<String, JsRecord<f64>>,
) -> Vec<HostAllocationMismatch> {
    let host_key = |region_name: Option<&str>, name: &str| {
        format!(
            "{}/{}",
            region_name.unwrap_or(""),
            short_host_name(Some(name))
        )
    };
    let mut expected: HashMap<String, ExpectedOnHost> = HashMap::new();
    for row in instances {
        let totals = expected
            .entry(host_key(row.region_name.as_deref(), &row.hypervisor_name))
            .or_insert(ExpectedOnHost {
                vcpu: 0.0,
                memory_mb: 0.0,
                count: 0.0,
                can_judge: true,
            });
        let flavor = row
            .flavor_id
            .as_deref()
            .filter(|id| !id.is_empty())
            .and_then(|id| {
                flavor_resources.get(&format!(
                    "{}/{id}",
                    row.region_name.as_deref().unwrap_or("")
                ))
            });
        totals.count += row.count;
        match flavor {
            Some(flavor) if row.moving_count.is_nan() || row.moving_count <= 0.0 => {
                totals.vcpu += record_or_zero(flavor, RESOURCE_VCPU) * row.count
                    + record_or_zero(flavor, RESOURCE_PCPU) * row.count;
                totals.memory_mb += record_or_zero(flavor, RESOURCE_MEMORY_MB) * row.count;
            }
            _ => totals.can_judge = false,
        }
    }

    let mut mismatches = Vec::new();
    for host in hosts {
        let vcpu = host.inventories.get(RESOURCE_VCPU);
        let pcpu = host.inventories.get(RESOURCE_PCPU);
        let memory = host.inventories.get(RESOURCE_MEMORY_MB);
        if vcpu.is_none() && pcpu.is_none() && memory.is_none() {
            continue;
        }
        let totals = expected.get(&host_key(host.region_name.as_deref(), &host.name));
        if totals.is_some_and(|totals| !totals.can_judge) {
            continue;
        }
        let used =
            |inventory: Option<&Inventory>| or_zero(inventory.map(|inventory| inventory.used));
        let vcpu_excess = used(vcpu) + used(pcpu) - or_zero(totals.map(|totals| totals.vcpu));
        let memory_mb_excess = used(memory) - or_zero(totals.map(|totals| totals.memory_mb));
        if vcpu_excess != 0.0 || memory_mb_excess != 0.0 {
            mismatches.push(HostAllocationMismatch {
                region_name: host.region_name.clone(),
                hypervisor_name: host.name.clone(),
                vcpu_excess,
                memory_mb_excess,
                instance_count: or_zero(totals.map(|totals| totals.count)),
            });
        }
    }
    mismatches
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn inventory(total: f64, reserved: f64, ratio: f64, used: f64) -> Inventory {
        Inventory {
            total,
            reserved,
            allocation_ratio: ratio,
            used,
            min_unit: None,
            max_unit: None,
            step_size: None,
        }
    }

    fn host(name: &str, state: HostState, inventories: &[(&str, Inventory)]) -> CapacityHost {
        CapacityHost {
            name: name.to_string(),
            region_name: None,
            zone: Some("nova".to_string()),
            aggregates: Vec::new(),
            state,
            instance_count: 0.0,
            inventories: inventories
                .iter()
                .map(|(class, inventory)| ((*class).to_string(), *inventory))
                .collect(),
        }
    }

    fn resources(entries: &[(&str, f64)]) -> JsRecord<f64> {
        entries
            .iter()
            .map(|(class, amount)| ((*class).to_string(), *amount))
            .collect()
    }

    #[test]
    fn capacity_is_what_placement_will_promise() {
        let inv = inventory(32.0, 2.0, 4.0, 100.0);
        assert_eq!(inventory_capacity(&inv), 120.0);
        assert_eq!(inventory_free(&inv), 20.0);
        // A ratio lowered under what is allocated leaves no room, and no debt.
        assert_eq!(inventory_free(&inventory(8.0, 0.0, 1.0, 10.0)), 0.0);
    }

    #[test]
    fn the_lowest_count_of_the_classes_asked_for_is_the_answer() {
        let inventories: Inventories = [
            (RESOURCE_VCPU.to_string(), inventory(16.0, 0.0, 1.0, 4.0)),
            (
                RESOURCE_MEMORY_MB.to_string(),
                inventory(8192.0, 0.0, 1.0, 0.0),
            ),
        ]
        .into_iter()
        .collect();
        let fit = fit_on_host(
            &inventories,
            &resources(&[(RESOURCE_VCPU, 2.0), (RESOURCE_MEMORY_MB, 4096.0)]),
        );
        assert_eq!(fit.fit, 2.0);
        assert_eq!(fit.limited_by.as_deref(), Some(RESOURCE_MEMORY_MB));
        let none = fit_on_host(&inventories, &resources(&[(RESOURCE_DISK_GB, 10.0)]));
        assert_eq!(none.fit, 0.0);
        assert_eq!(none.limited_by.as_deref(), Some(RESOURCE_DISK_GB));
    }

    #[test]
    fn a_flavor_asks_for_what_nova_would() {
        let specs = vec![
            ("hw:cpu_policy".to_string(), json!("dedicated")),
            ("hw:emulator_threads_policy".to_string(), json!("isolate")),
            ("resources1:VGPU".to_string(), json!("1")),
            ("resources:DISK_GB".to_string(), json!(0)),
            ("trait:CUSTOM_FAST".to_string(), json!("required")),
            ("trait1:HW_X".to_string(), json!("forbidden")),
        ];
        let request = flavor_request(&FlavorSize {
            vcpus: Some(4.0),
            ram_mib: Some(8192.0),
            disk_gib: Some(40.0),
            swap_mib: Some(1500.0),
            extra_specs: &specs,
            ..FlavorSize::default()
        });
        assert_eq!(
            request.resources.entries(),
            vec![
                (RESOURCE_PCPU, &5.0),
                (RESOURCE_MEMORY_MB, &8192.0),
                ("VGPU", &1.0)
            ]
        );
        assert_eq!(request.required_traits, vec!["CUSTOM_FAST"]);
        assert_eq!(request.forbidden_traits, vec!["HW_X"]);
    }

    #[test]
    fn a_query_is_read_as_a_label_carries_it() {
        let parsed = parse_resources_query(Some("VCPU:2, MEMORY_MB:2048,:5,DISK_GB:0,__proto__:1"));
        assert_eq!(
            parsed.entries(),
            vec![(RESOURCE_VCPU, &2.0), (RESOURCE_MEMORY_MB, &2048.0)]
        );
    }

    #[test]
    fn inventories_are_read_from_their_facts() {
        let facts = json!({
            "inventory:VCPU:total": 16, "inventory:VCPU:ratio": 4, "inventory:VCPU:seen": 100,
            "inventory:VGPU:total": 2, "inventory:VGPU:seen": 97,
            "inventory:MEMORY_MB:used": 10,
            "inventory::total": 5, "inventory:DISK_GB:total": "7", "other": 1
        });
        let inventories = read_inventories(facts.as_object());
        assert_eq!(inventories.len(), 1);
        assert_eq!(
            inventories.get(RESOURCE_VCPU),
            Some(&inventory(16.0, 0.0, 4.0, 0.0))
        );
    }

    #[test]
    fn a_zone_that_cannot_lose_its_largest_host_says_so() {
        let a = host(
            "a",
            HostState::Up,
            &[(RESOURCE_VCPU, inventory(10.0, 0.0, 1.0, 8.0))],
        );
        let b = host(
            "b",
            HostState::Up,
            &[(RESOURCE_VCPU, inventory(4.0, 0.0, 1.0, 2.0))],
        );
        let headroom = host_failure_headroom(&[&a, &b]);
        assert_eq!(headroom.state, HostFailureState::CannotLoseAHost);
        assert_eq!(headroom.resources.first().map(|r| r.short_by), Some(6.0));
        assert_eq!(
            host_failure_headroom(&[&a]).state,
            HostFailureState::TooFewHosts
        );
        let off = host("c", HostState::Disabled, &[]);
        assert_eq!(
            host_failure_headroom(&[&a, &off]).state,
            HostFailureState::HostDisabled
        );
    }

    #[test]
    fn classes_are_ordered_as_every_page_lists_them() {
        let mut classes = vec!["VGPU", "DISK_GB", "CUSTOM_A", "VCPU", "MEMORY_MB", "PCPU"];
        classes.sort_by(|a, b| compare_resource_classes(a, b));
        assert_eq!(
            classes,
            ["VCPU", "PCPU", "MEMORY_MB", "DISK_GB", "CUSTOM_A", "VGPU"]
        );
    }

    #[test]
    fn math_keeps_javascript_s_signs() {
        assert!(js_max(f64::NAN, 1.0).is_nan());
        assert!(js_max(-0.0, 0.0).is_sign_positive());
        assert!(js_min(0.0, -0.0).is_sign_negative());
        assert_eq!(or_zero(Some(f64::NAN)), 0.0);
    }

    #[test]
    fn flavor_request_applies_resources_override_before_numbered_groups() {
        // Alphabetical/BTreeMap key order puts `resources1:` before `resources:`.
        let specs = [
            ("resources1:VCPU".to_string(), json!("2")),
            ("resources:VCPU".to_string(), json!("4")),
        ];
        let req = flavor_request(&FlavorSize {
            vcpus: Some(1.0),
            ram_mib: Some(2048.0),
            disk_gib: Some(20.0),
            extra_specs: &specs,
            ..FlavorSize::default()
        });
        assert_eq!(req.resources.get(RESOURCE_VCPU), Some(&6.0));

        // Distinct classes still keep their first-seen encounter order from `extra_specs`.
        let ordered_specs = [
            ("resources-x:PCPU".to_string(), json!("1")),
            (
                "resources:CUSTOM_BAREMETAL_GOLD".to_string(),
                json!("4 GPUs"),
            ),
        ];
        let ordered = flavor_request(&FlavorSize {
            vcpus: Some(1.0),
            ram_mib: Some(1000.5),
            disk_gib: Some(10.0),
            extra_specs: &ordered_specs,
            ..FlavorSize::default()
        });
        let keys: Vec<&str> = ordered
            .resources
            .entries()
            .into_iter()
            .map(|(k, _)| k)
            .collect();
        assert_eq!(
            keys,
            vec![
                "VCPU",
                "MEMORY_MB",
                "DISK_GB",
                "PCPU",
                "CUSTOM_BAREMETAL_GOLD"
            ]
        );
    }

    #[test]
    fn total_float_comparators_handle_nan_and_infinities_without_panicking() {
        let mut asc = [
            f64::NAN,
            2.0,
            f64::INFINITY,
            -0.0,
            0.0,
            f64::NEG_INFINITY,
            f64::NAN,
            1.0,
        ];
        asc.sort_by(|a, b| compare_f64_asc(*a, *b));
        assert_eq!(asc[0], f64::NEG_INFINITY);
        assert!(asc[asc.len() - 1].is_nan());

        let mut desc = [
            f64::NAN,
            1.0,
            f64::INFINITY,
            2.0,
            f64::NEG_INFINITY,
            f64::NAN,
        ];
        desc.sort_by(|a, b| compare_f64_desc(*a, *b));
        assert_eq!(desc[0], f64::INFINITY);
        assert!(desc[desc.len() - 1].is_nan());
    }
}
