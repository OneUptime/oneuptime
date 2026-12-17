//! What a batch's readings say of a part once all of them are read: Node's
//! `finishOpenStackResource` and `finishOpenStackBatch`, and which rows the batch leaves to
//! be put right against rows it did not say anything of.

use super::folds::{BYTES_PER_GIB, BYTES_PER_MIB};
use super::{iso, kind, short_host_name, Part, PlacementReading, STATUS_UP};
use crate::inventory::js::js_number_value;
use chrono::{DateTime, TimeDelta, Utc};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};

/// `ROUTER_AGENTS_GONE_AFTER_MS`: how long after its agents were last said a router that is
/// read without any has none.
const ROUTER_AGENTS_GONE_AFTER: TimeDelta = TimeDelta::minutes(10);

const HOUR_IN_MS: i64 = 60 * 60 * 1000;

/// The resource classes a hypervisor's columns hold, and what one unit of each is.
const VCPU: &str = "VCPU";
const MEMORY_MB: &str = "MEMORY_MB";
const DISK_GB: &str = "DISK_GB";

/// What Placement says a host can give of one resource class, and has given.
#[derive(Debug, Clone, Copy, Default)]
struct Capacity {
    capacity: Option<f64>,
    usage: Option<f64>,
    /// The total is read and what makes a capacity of it is not.
    is_partial: bool,
}

/// `placementCapacity`.
fn capacity_of(reading: Option<&PlacementReading>) -> Capacity {
    let Some(reading) = reading else {
        return Capacity::default();
    };
    match (reading.total, reading.reserved, reading.ratio) {
        (Some(total), Some(reserved), Some(ratio)) => Capacity {
            capacity: Some((total - reserved).max(0.0) * ratio),
            usage: reading.usage,
            is_partial: false,
        },
        (total, _, _) => Capacity {
            capacity: None,
            usage: reading.usage,
            is_partial: total.is_some(),
        },
    }
}

/// `getOpenStackInventoryFactKey`.
pub(super) fn inventory_fact_key(resource_class: &str, field: &str) -> String {
    format!("inventory:{resource_class}:{field}")
}

impl Part {
    /// `finishOpenStackResource`.
    fn finish(&mut self) {
        match self.kind {
            kind::SERVICE => self.finish_agent_records(),
            kind::PLACEMENT_PROVIDER => self.tell_inventories(),
            kind::FLAVOR => self.finish_placement_answer(),
            kind::HYPERVISOR => self.finish_hypervisor(),
            kind::STORAGE_POOL => {
                let free = self.facts.get("freeBytes").and_then(Value::as_f64);
                if let (Some(capacity), Some(free)) = (self.disk_capacity_bytes, free) {
                    self.disk_allocated_bytes = Some((capacity - free).max(0.0));
                }
            }
            kind::NETWORK => self.finish_addresses(),
            _ => {}
        }
        for (key, reading) in std::mem::take(&mut self.quota) {
            if let (Some(used), Some(limit)) = (reading.used, reading.limit) {
                self.tell(
                    &key,
                    json!({
                        "used": js_number_value(used),
                        "limit": js_number_value(limit),
                        "observedAt": iso(self.observed_at),
                    }),
                );
            }
        }
    }

    /// `finishAgentRecords`: a host that was installed again holds its old record beside its
    /// new one; it is up when any of them is.
    fn finish_agent_records(&mut self) {
        let records = std::mem::take(&mut self.agent_records);
        if records.is_empty() {
            return;
        }
        let (alive, stale): (Vec<_>, Vec<_>) =
            records.into_iter().partition(|(_, is_alive)| *is_alive);
        let stale: Vec<String> = stale.into_iter().map(|(id, _)| id).collect();
        match alive.into_iter().next() {
            Some((id, _)) if !stale.is_empty() => {
                self.status = Some(STATUS_UP.to_string());
                self.tell("agentId", Value::from(id));
                self.tell("staleAgentIds", Value::from(stale));
            }
            _ => self.tell("staleAgentIds", Value::Null),
        }
    }

    /// `setInventoryFacts`: what Placement said of each resource class, as it said it: a
    /// batch may hold one half, and the row keeps the other.
    fn tell_inventories(&mut self) {
        let seen_hour = self.observed_at.timestamp_millis().div_euclid(HOUR_IN_MS);
        for (resource_class, reading) in self.placement.clone() {
            for (field, value) in [
                ("total", reading.total),
                ("reserved", reading.reserved),
                ("ratio", reading.ratio),
                ("used", reading.usage),
            ] {
                if let Some(value) = value {
                    self.tell(
                        &inventory_fact_key(&resource_class, field),
                        js_number_value(value),
                    );
                }
            }
            if reading.total.is_some() {
                self.tell(
                    &inventory_fact_key(&resource_class, "seen"),
                    Value::from(seen_hour),
                );
            }
        }
    }

    fn finish_placement_answer(&mut self) {
        let Some(answer) = self
            .placement_answer
            .take()
            .filter(|answer| answer.asked_at.is_some())
        else {
            return;
        };
        let mut said = answer.region;
        said.insert("byZone".to_string(), Value::Object(answer.by_zone));
        said.insert(
            "byAggregate".to_string(),
            Value::Object(answer.by_aggregate),
        );
        self.tell("placementAnswer", Value::Object(said));
    }

    /// What a hypervisor can give: Placement's word where it has one, and Nova's otherwise.
    fn finish_hypervisor(&mut self) {
        self.tell_inventories();
        let vcpu = capacity_of(self.placement.get(VCPU));
        let memory = capacity_of(self.placement.get(MEMORY_MB));
        let disk = capacity_of(self.placement.get(DISK_GB));
        self.has_part_reading = vcpu.is_partial || memory.is_partial || disk.is_partial;

        if let Some(capacity) = vcpu.capacity {
            self.vcpu_capacity = Some(capacity);
        } else if !vcpu.is_partial
            && self.nova.vcpus_available.is_some()
            && self.nova.vcpus_used.is_some()
        {
            self.vcpu_capacity = self.nova.vcpus_available;
        }
        if vcpu.usage.is_some() {
            self.vcpu_allocated = vcpu.usage;
        }
        if let Some(capacity) = memory.capacity {
            self.memory_capacity_bytes = Some(capacity * BYTES_PER_MIB);
        } else if !memory.is_partial && self.nova.memory_available_bytes.is_some() {
            self.memory_capacity_bytes = self.nova.memory_available_bytes;
        }
        if let Some(usage) = memory.usage {
            self.memory_allocated_bytes = Some(usage * BYTES_PER_MIB);
        }
        if let Some(capacity) = disk.capacity {
            self.disk_capacity_bytes = Some(capacity * BYTES_PER_GIB);
        } else if !disk.is_partial && self.nova.disk_available_bytes.is_some() {
            self.disk_capacity_bytes = self.nova.disk_available_bytes;
        }
        if let Some(usage) = disk.usage {
            self.disk_allocated_bytes = Some(usage * BYTES_PER_GIB);
        }

        let mut ratios = Map::new();
        let mut totals = Map::new();
        for resource_class in [VCPU, MEMORY_MB, DISK_GB] {
            let Some(reading) = self.placement.get(resource_class) else {
                continue;
            };
            if let Some(ratio) = reading.ratio {
                ratios.insert(resource_class.to_string(), js_number_value(ratio));
            }
            if let Some(total) = reading.total {
                totals.insert(resource_class.to_string(), js_number_value(total));
            }
        }
        if !ratios.is_empty() {
            self.tell("allocationRatios", Value::Object(ratios));
        }
        if !totals.is_empty() {
            self.tell("resourceTotals", Value::Object(totals));
        }
    }

    /// How many addresses a network has and uses: its IPv4 subnets', or every subnet's when
    /// it has no IPv4 one.
    fn finish_addresses(&mut self) {
        let subnets = std::mem::take(&mut self.subnets);
        if subnets.is_empty() {
            return;
        }
        let is_v6 = |version: &Option<String>| version.as_deref() == Some("6");
        let has_v4 = subnets.values().any(|subnet| !is_v6(&subnet.ip_version));
        let mut total = 0.0;
        let mut used = 0.0;
        let mut by_subnet = Map::new();
        for (name, subnet) in subnets {
            if !has_v4 || !is_v6(&subnet.ip_version) {
                total += subnet.total.unwrap_or(0.0);
                used += subnet.used.unwrap_or(0.0);
            }
            let mut said = Map::new();
            for (field, value) in [
                ("total", subnet.total.map(js_number_value)),
                ("used", subnet.used.map(js_number_value)),
                ("cidr", subnet.cidr.map(Value::from)),
                ("ipVersion", subnet.ip_version.map(Value::from)),
            ] {
                if let Some(value) = value {
                    said.insert(field.to_string(), value);
                }
            }
            by_subnet.insert(name, Value::Object(said));
        }
        self.tell("ipsBySubnet", Value::Object(by_subnet));
        self.tell("ipsTotal", js_number_value(total));
        self.tell("ipsUsed", js_number_value(used));
    }

    /// The `nova-compute` this part is, by the host it runs on.
    fn compute_host(&self) -> Option<&str> {
        if self.kind == kind::SERVICE && self.name.as_deref() == Some("nova-compute") {
            return self.host_fact();
        }
        None
    }
}

/// A host of a region, whichever of its names says it.
fn host_key(region: Option<&str>, host: &str) -> String {
    format!("{}/{}", region.unwrap_or(""), short_host_name(host))
}

/// `finishOpenStackBatch`: each part finished, and each hypervisor in the state its
/// `nova-compute` is in.
pub(super) fn finish_batch(mut parts: Vec<Part>) -> Vec<Part> {
    for part in &mut parts {
        part.finish();
    }
    let computes: BTreeMap<String, Part> = parts
        .iter()
        .filter_map(|part| {
            let host = part.compute_host()?;
            Some((host_key(part.region_name.as_deref(), host), part.clone()))
        })
        .collect();
    for part in &mut parts {
        if part.kind != kind::HYPERVISOR {
            continue;
        }
        let host = part.hypervisor_name.as_deref().unwrap_or("");
        let Some(compute) = computes.get(&host_key(part.region_name.as_deref(), host)) else {
            continue;
        };
        part.status.clone_from(&compute.status);
        part.status_observed_at = compute.status_observed_at;
        part.admin_state.clone_from(&compute.admin_state);
        part.disabled_reason.clone_from(&compute.disabled_reason);
        if part.availability_zone.is_none() {
            part.availability_zone
                .clone_from(&compute.availability_zone);
        }
    }
    parts
}

/// `getOpenStackHostsToReconcile`: the hosts whose hypervisor or whose `nova-compute` this
/// batch said, and not both: the rows say the rest.
pub(super) fn hosts_to_reconcile(parts: &[Part]) -> Vec<String> {
    let hypervisors: BTreeSet<&str> = parts
        .iter()
        .filter(|part| part.kind == kind::HYPERVISOR)
        .map(|part| short_host_name(part.hypervisor_name.as_deref().unwrap_or("")))
        .collect();
    let computes: BTreeSet<&str> = parts
        .iter()
        .filter_map(Part::compute_host)
        .map(short_host_name)
        .collect();
    hypervisors
        .symmetric_difference(&computes)
        .map(|host| (*host).to_string())
        .collect()
}

/// A router that was read without an agent that carries it.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct RouterWithoutAgents {
    pub(super) external_id: String,
    /// Agents its row last heard of before this are gone.
    pub(super) agents_reported_before: DateTime<Utc>,
}

/// `getOpenStackRoutersWithoutAgents`.
pub(super) fn routers_without_agents(parts: &[Part]) -> Vec<RouterWithoutAgents> {
    parts
        .iter()
        .filter(|part| part.kind == kind::ROUTER && !part.facts.contains_key("l3Agents"))
        .filter_map(|part| {
            Some(RouterWithoutAgents {
                external_id: part.external_id.clone(),
                agents_reported_before: part.router_seen_at? - ROUTER_AGENTS_GONE_AFTER,
            })
        })
        .collect()
}

/// `getOpenStackHostsWithPartReadings`: the hypervisors whose capacity is to be worked out
/// from what their row holds, as this batch holds half of it.
pub(super) fn hosts_with_part_readings(parts: &[Part]) -> Vec<String> {
    parts
        .iter()
        .filter(|part| part.has_part_reading)
        .filter_map(|part| part.hypervisor_name.clone())
        .collect()
}

/// `hasOpenStackContainerClusterProjectToJoin`.
pub(super) fn has_container_cluster_project_to_join(parts: &[Part]) -> bool {
    parts
        .iter()
        .any(|part| matches!(part.kind, kind::CONTAINER_CLUSTER | kind::STACK))
}
